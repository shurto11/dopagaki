use crate::player::base_dir;
use std::process::Command;

fn read_gas_url() -> Option<String> {
    std::fs::read_to_string(base_dir().join("gas_url.txt"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s.starts_with("http"))
}

pub fn read_device_name() -> String {
    std::fs::read_to_string(base_dir().join("device_name.txt"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "PC".to_string())
}

fn today() -> String {
    Command::new("date")
        .args(["+%Y-%m-%d", "--iso-8601"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

/// 動画再生開始を GAS に通知（本数カウント用）
pub fn send_start(video_url: &str) {
    let Some(gas_url) = read_gas_url() else {
        return;
    };
    let device = read_device_name();
    let payload = serde_json::json!({
        "device": device,
        "date": today(),
        "videoType": "shorts",
        "videoUrl": video_url,
        "eventType": "start"
    })
    .to_string();
    send_background(gas_url, payload);
}

/// 視聴秒数を GAS に送信（180秒でキャップ）
pub fn send_time(video_url: &str, seconds: u64) {
    if seconds == 0 {
        return;
    }
    let Some(gas_url) = read_gas_url() else {
        return;
    };
    let device = read_device_name();
    let capped = seconds.min(180);
    let payload = serde_json::json!({
        "device": device,
        "date": today(),
        "videoType": "shorts",
        "videoUrl": video_url,
        "seconds": capped
    })
    .to_string();
    send_background(gas_url, payload);
    eprintln!("[gas] sent {}s for {video_url}", capped);
}

fn send_background(url: String, json: String) {
    std::thread::spawn(move || {
        let _ = Command::new("curl")
            .args([
                "-s",
                "-o",
                "/dev/null",
                "-X",
                "POST",
                "-H",
                "Content-Type: application/json",
                "-d",
                &json,
                "--max-time",
                "15",
                "-L",
                &url,
            ])
            .output();
    });
}
