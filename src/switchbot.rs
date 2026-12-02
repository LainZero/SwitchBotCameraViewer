//! SwitchBot クラウド API (v1.1) からカメラ情報を取得する。

use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::time::Duration;

const BASE: &str = "https://api.switch-bot.com/v1.1";

fn get(agent: &ureq::Agent, token: &str, path: &str) -> Result<Value> {
    let body = agent
        .get(format!("{BASE}{path}"))
        .header("Authorization", token)
        .call()?
        .body_mut()
        .read_to_string()?;
    let v: Value = serde_json::from_str(&body)?;
    if v["statusCode"].as_i64() != Some(100) {
        bail!("API エラー: {}", v["message"].as_str().unwrap_or("不明"));
    }
    Ok(v["body"].clone())
}

/// カメラを探して情報を文字列で返す。`device_id` が空なら最初に見つかったカメラ。
/// 戻り値: (表示用テキスト, deviceId)
pub fn camera_info(token: &str, device_id: &str) -> Result<(String, String)> {
    if token.is_empty() {
        bail!("トークンが設定されていません");
    }
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .into();
    let list = get(&agent, token, "/devices")?;
    let devices = list["deviceList"].as_array().context("deviceList がありません")?;
    let dev = devices
        .iter()
        .find(|d| {
            if device_id.is_empty() {
                d["deviceType"].as_str().is_some_and(|t| t.contains("Cam"))
            } else {
                d["deviceId"].as_str() == Some(device_id)
            }
        })
        .context("カメラが見つかりません")?;
    let id = dev["deviceId"].as_str().unwrap_or_default().to_string();
    let mut text = format!(
        "名前: {}\n種類: {}\nID: {}",
        dev["deviceName"].as_str().unwrap_or("?"),
        dev["deviceType"].as_str().unwrap_or("?"),
        id
    );
    if let Ok(st) = get(&agent, token, &format!("/devices/{id}/status")) {
        if let Some(online) = st["online"].as_bool() {
            text += &format!("\nオンライン: {}", if online { "はい" } else { "いいえ" });
        }
        if let Some(v) = st["version"].as_str() {
            text += &format!("\nファーム: {v}");
        }
    }
    Ok((text, id))
}
