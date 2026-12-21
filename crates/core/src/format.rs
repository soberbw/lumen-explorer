use chrono::{DateTime, Local, TimeZone};

pub fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;

    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < MB {
        format!("{:.1} KB", b / KB)
    } else if b < GB {
        format!("{:.1} MB", b / MB)
    } else if b < TB {
        format!("{:.2} GB", b / GB)
    } else {
        format!("{:.2} TB", b / TB)
    }
}

pub fn format_exact_bytes(bytes: u64) -> String {
    let s = bytes.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    let formatted: String = out.chars().rev().collect();
    format!("{formatted} 字节")
}

pub fn format_speed(bytes_per_sec: f64) -> String {
    if bytes_per_sec <= 0.0 {
        return "0 B/s".to_owned();
    }
    format!("{}/s", format_size(bytes_per_sec as u64))
}

pub fn format_duration_ms(ms: u64) -> String {
    if ms == 0 {
        return String::new();
    }
    let secs = ms / 1000;
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

pub fn format_remaining_secs(secs: u64) -> String {
    if secs < 60 {
        format!("约 {secs} 秒")
    } else if secs < 3600 {
        format!("约 {} 分 {} 秒", secs / 60, secs % 60)
    } else {
        format!("约 {} 小时 {} 分", secs / 3600, (secs % 3600) / 60)
    }
}

pub fn format_timestamp_ms(ms: i64) -> String {
    if ms <= 0 {
        return "—".to_owned();
    }
    match Local.timestamp_millis_opt(ms).single() {
        Some(dt) => dt.format("%Y-%m-%d %H:%M").to_string(),
        None => "—".to_owned(),
    }
}

pub fn format_timestamp_full_ms(ms: i64) -> String {
    if ms <= 0 {
        return "—".to_owned();
    }
    match Local.timestamp_millis_opt(ms).single() {
        Some(dt) => dt.format("%Y-%m-%d %H:%M:%S").to_string(),
        None => "—".to_owned(),
    }
}

pub fn filetime_to_unix_ms(ft_low: u32, ft_high: u32) -> i64 {
    const WINDOWS_TO_UNIX_EPOCH_100NS: u64 = 116_444_736_000_000_000;
    let ft = ((ft_high as u64) << 32) | (ft_low as u64);
    if ft <= WINDOWS_TO_UNIX_EPOCH_100NS {
        0
    } else {
        ((ft - WINDOWS_TO_UNIX_EPOCH_100NS) / 10_000) as i64
    }
}

pub fn date_yyyymmdd_from_ms(ms: i64) -> String {
    let dt: DateTime<Local> = if ms > 0 {
        Local.timestamp_millis_opt(ms).single().unwrap_or_else(Local::now)
    } else {
        Local::now()
    };
    dt.format("%Y-%m-%d").to_string()
}

pub fn format_attrs(attrs: u32) -> String {
    use crate::entry::attrs as a;
    let mut s = String::with_capacity(5);
    if attrs & a::READONLY != 0 {
        s.push('R');
    }
    if attrs & a::HIDDEN != 0 {
        s.push('H');
    }
    if attrs & a::SYSTEM != 0 {
        s.push('S');
    }
    if attrs & a::ARCHIVE != 0 {
        s.push('A');
    }
    if s.is_empty() {
        "—".to_owned()
    } else {
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_durations() {
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1536), "1.5 KB");
        assert_eq!(format_exact_bytes(1234567), "1,234,567 字节");
        assert_eq!(format_duration_ms(75_000), "01:15");
        assert_eq!(format_duration_ms(3_665_000), "1:01:05");
    }
}
