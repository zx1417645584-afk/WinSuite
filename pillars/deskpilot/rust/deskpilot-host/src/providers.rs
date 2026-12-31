//! Shared pure-Rust data providers & gauge helpers for Dynamic Island and Desktop Widgets:
//! - Exact 1901-2100 Chinese Lunisolar calendar (`LunarAlmanacHelper` 1:1 parity, 0% CPU)
//! - Cached async `wttr.in` weather query via WinHTTP (`WeatherProvider` 1:1 parity)
//! - Lightweight Win32 CPU / MEM / GPU / Net telemetry sampler (`PerfSampler`, active-only)
//! - Anti-aliased D2D ring-arc gauge primitive builder

use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use deskpilot_glass::{
    OverlayEllipse, OverlayLine, OverlayPrimitive, OverlayRichText, OverlayTextAlign,
};
use windows_sys::Win32::Foundation::{FILETIME, FreeLibrary, HMODULE, HWND, WPARAM};
use windows_sys::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetTimeouts,
};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, REG_BINARY, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::GetSystemTimes;
use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::desktop::to_wide_z;

/// Exact 1901-2100 Chinese Lunisolar bitmask table matching .NET `ChineseLunisolarCalendar`:
/// - bits 0..3: leap month (0 = none, 1..12)
/// - bits 4..15: month 1..12 has 30 days (bit `16 - m`)
/// - bit 16: leap month has 30 days
const LUNAR_INFO_1901_2100: [u32; 200] = [
    0x04AE0, 0x0A570, 0x054D5, 0x0D260, 0x0D950, 0x16554, 0x056A0, 0x09AD0, 0x055D2, 0x04AE0,
    0x0A5B6, 0x0A4D0, 0x0D250, 0x1D255, 0x0B540, 0x0D6A0, 0x0ADA2, 0x095B0, 0x14977, 0x04970,
    0x0A4B0, 0x0B4B5, 0x06A50, 0x06D40, 0x1AB54, 0x02B60, 0x09570, 0x052F2, 0x04970, 0x06566,
    0x0D4A0, 0x0EA50, 0x16A95, 0x05AD0, 0x02B60, 0x186E3, 0x092E0, 0x1C8D7, 0x0C950, 0x0D4A0,
    0x1D8A6, 0x0B550, 0x056A0, 0x1A5B4, 0x025D0, 0x092D0, 0x0D2B2, 0x0A950, 0x0B557, 0x06CA0,
    0x0B550, 0x15355, 0x04DA0, 0x0A5B0, 0x14573, 0x052B0, 0x0A9A8, 0x0E950, 0x06AA0, 0x0AEA6,
    0x0AB50, 0x04B60, 0x0AAE4, 0x0A570, 0x05260, 0x0F263, 0x0D950, 0x05B57, 0x056A0, 0x096D0,
    0x04DD5, 0x04AD0, 0x0A4D0, 0x0D4D4, 0x0D250, 0x0D558, 0x0B540, 0x0B6A0, 0x195A6, 0x095B0,
    0x049B0, 0x0A974, 0x0A4B0, 0x0B27A, 0x06A50, 0x06D40, 0x0AF46, 0x0AB60, 0x09570, 0x04AF5,
    0x04970, 0x064B0, 0x074A3, 0x0EA50, 0x06B58, 0x05AC0, 0x0AB60, 0x096D5, 0x092E0, 0x0C960,
    0x0D954, 0x0D4A0, 0x0DA50, 0x07552, 0x056A0, 0x0ABB7, 0x025D0, 0x092D0, 0x0CAB5, 0x0A950,
    0x0B4A0, 0x0BAA4, 0x0AD50, 0x055D9, 0x04BA0, 0x0A5B0, 0x15176, 0x052B0, 0x0A930, 0x07954,
    0x06AA0, 0x0AD50, 0x05B52, 0x04B60, 0x0A6E6, 0x0A4E0, 0x0D260, 0x0EA65, 0x0D530, 0x05AA0,
    0x076A3, 0x096D0, 0x04AFB, 0x04AD0, 0x0A4D0, 0x1D0B6, 0x0D250, 0x0D520, 0x0DD45, 0x0B5A0,
    0x056D0, 0x055B2, 0x049B0, 0x0A577, 0x0A4B0, 0x0AA50, 0x1B255, 0x06D20, 0x0ADA0, 0x14B63,
    0x09370, 0x049F8, 0x04970, 0x064B0, 0x168A6, 0x0EA50, 0x06B20, 0x1A6C4, 0x0AAE0, 0x092E0,
    0x0D2E3, 0x0C960, 0x0D557, 0x0D4A0, 0x0DA50, 0x05D55, 0x056A0, 0x0A6D0, 0x055D4, 0x052D0,
    0x0A9B8, 0x0A950, 0x0B4A0, 0x0B6A6, 0x0AD50, 0x055A0, 0x0ABA4, 0x0A5B0, 0x052B0, 0x0B273,
    0x06930, 0x07337, 0x06AA0, 0x0AD50, 0x14B55, 0x04B60, 0x0A570, 0x054E4, 0x0D260, 0x0E968,
    0x0D520, 0x0DAA0, 0x16AA6, 0x056D0, 0x04AE0, 0x0A9D4, 0x0A4D0, 0x0D150, 0x0F252, 0x0D520,
];

const STEMS: [&str; 10] = ["甲", "乙", "丙", "丁", "戊", "己", "庚", "辛", "壬", "癸"];
const BRANCHES: [&str; 12] = ["子", "丑", "寅", "卯", "辰", "巳", "午", "未", "申", "酉", "戌", "亥"];
const ZODIACS: [&str; 12] = ["鼠", "牛", "虎", "兔", "龙", "蛇", "马", "羊", "猴", "鸡", "狗", "猪"];
const LUNAR_MONTHS: [&str; 12] = ["正", "二", "三", "四", "五", "六", "七", "八", "九", "十", "冬", "腊"];
const LUNAR_DAYS: [&str; 30] = [
    "初一", "初二", "初三", "初四", "初五", "初六", "初七", "初八", "初九", "初十",
    "十一", "十二", "十三", "十四", "十五", "十六", "十七", "十八", "十九", "二十",
    "廿一", "廿二", "廿三", "廿四", "廿五", "廿六", "廿七", "廿八", "廿九", "三十",
];
const YI_POOL: [&str; 6] = [
    "规划整理 · 专注创作 · 出行会友",
    "开市启新 · 学习进修 · 整理归纳",
    "签约协作 · 运动健身 · 静心阅读",
    "代码重构 · 创意构思 · 拜访交流",
    "收纳断舍离 · 居家焕新 · 早睡养神",
    "复盘总结 · 摄影采风 · 听乐放松",
];
const JI_POOL: [&str; 6] = [
    "熬夜透支 · 急躁决策",
    "拖延积压 · 盲目跟风",
    "久坐不动 · 情绪内耗",
    "冲动消费 · 杂乱堆积",
    "过度劳累 · 分心多任务",
    "暴饮暴食 · 固执己见",
];

#[derive(Debug, Clone)]
pub struct LunarInfo {
    #[allow(dead_code)]
    pub ganzhi_year: String,
    pub month_day_text: String,
    #[allow(dead_code)]
    pub yi_text: String,
    #[allow(dead_code)]
    pub ji_text: String,
    pub week_of_year: i32,
}

fn is_leap_gregorian(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

pub fn days_in_gregorian_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_gregorian(year) {
                29
            } else {
                28
            }
        }
        _ => 30,
    }
}

/// Howard Hinnant civil-from-days / days-from-civil (exact, zero overflow).
fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = y as i64 - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = m as i64;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// Returns day of week: 0 = Sunday, 1 = Monday .. 6 = Saturday.
pub fn day_of_week(year: i32, month: u32, day: u32) -> u32 {
    let z = days_from_civil(year, month, day);
    (z + 4).rem_euclid(7) as u32
}

/// Matches C# `CalendarWeekRule.FirstFourDayWeek, DayOfWeek.Monday`.
pub fn iso_week_of_year(year: i32, month: u32, day: u32) -> i32 {
    let doy = (days_from_civil(year, month, day) - days_from_civil(year, 1, 1)) as i32 + 1;
    let dow_mon0 = ((day_of_week(year, month, day) as i32) + 6) % 7; // Mon=0..Sun=6
    let iso_week = (doy - dow_mon0 + 10) / 7;
    if iso_week < 1 {
        let prev_days = if is_leap_gregorian(year - 1) { 366 } else { 365 };
        let prev_dec31_dow = ((day_of_week(year - 1, 12, 31) as i32) + 6) % 7;
        (prev_days - prev_dec31_dow + 10) / 7
    } else if iso_week == 53 {
        let dec31_dow = ((day_of_week(year, 12, 31) as i32) + 6) % 7;
        if dec31_dow < 3 { 1 } else { 53 }
    } else {
        iso_week
    }
}

fn lunar_leap_month(info: u32) -> u32 {
    info & 0xF
}

fn lunar_leap_days(info: u32) -> i32 {
    if lunar_leap_month(info) == 0 {
        0
    } else if (info & 0x10000) != 0 {
        30
    } else {
        29
    }
}

fn lunar_month_days(info: u32, month: u32) -> i32 {
    if (info & (0x10000 >> month)) != 0 {
        30
    } else {
        29
    }
}

fn lunar_year_days(info: u32) -> i32 {
    let mut sum = 348;
    let mut mask = 0x8000u32;
    while mask > 0x8 {
        if (info & mask) != 0 {
            sum += 1;
        }
        mask >>= 1;
    }
    sum + lunar_leap_days(info)
}

pub fn compute_lunar_info(year: i32, month: u32, day: u32) -> LunarInfo {
    let week_of_year = iso_week_of_year(year, month, day);
    let seed = (year * 372 + (month as i32) * 31 + (day as i32)).unsigned_abs() as usize;
    let yi_text = YI_POOL[seed % YI_POOL.len()].to_string();
    let ji_text = JI_POOL[(seed / 3) % JI_POOL.len()].to_string();

    // Base epoch: 1901-02-19 = Lunar 1901-01-01
    let mut offset = (days_from_civil(year, month, day) - days_from_civil(1901, 2, 19)) as i32;
    if offset < 0 || year < 1901 || year > 2100 {
        let stem_idx = (year - 4).rem_euclid(10) as usize;
        let branch_idx = (year - 4).rem_euclid(12) as usize;
        return LunarInfo {
            ganzhi_year: format!("{}{}{}年", STEMS[stem_idx], BRANCHES[branch_idx], ZODIACS[branch_idx]),
            month_day_text: "农历".to_string(),
            yi_text,
            ji_text,
            week_of_year,
        };
    }

    let mut l_year = 1901i32;
    for info in LUNAR_INFO_1901_2100 {
        let yd = lunar_year_days(info);
        if offset < yd {
            break;
        }
        offset -= yd;
        l_year += 1;
    }

    let idx = (l_year - 1901).clamp(0, 199) as usize;
    let info = LUNAR_INFO_1901_2100[idx];
    let leap = lunar_leap_month(info);
    let mut is_leap = false;
    let mut l_month = 1u32;

    while l_month <= 12 {
        let days_in_m = if leap > 0 && l_month == leap + 1 && !is_leap {
            l_month -= 1;
            is_leap = true;
            lunar_leap_days(info)
        } else {
            lunar_month_days(info, l_month)
        };
        if offset < days_in_m {
            break;
        }
        offset -= days_in_m;
        if is_leap && l_month == leap {
            is_leap = false;
        }
        l_month += 1;
    }

    let l_day = (offset + 1).clamp(1, 30) as usize;
    let stem_idx = (l_year - 4).rem_euclid(10) as usize;
    let branch_idx = (l_year - 4).rem_euclid(12) as usize;
    let m_text = format!(
        "{}{}月",
        if is_leap { "闰" } else { "" },
        LUNAR_MONTHS[(l_month as usize).saturating_sub(1).min(11)]
    );
    let d_text = LUNAR_DAYS[l_day.saturating_sub(1).min(29)];

    LunarInfo {
        ganzhi_year: format!("{}{}{}年", STEMS[stem_idx], BRANCHES[branch_idx], ZODIACS[branch_idx]),
        month_day_text: format!("{}{}", m_text, d_text),
        yi_text,
        ji_text,
        week_of_year,
    }
}

// --- Cached Async Weather Provider (`wttr.in`) ---

#[derive(Debug, Clone)]
pub struct WeatherData {
    #[allow(dead_code)]
    pub city: String,
    pub temp_c: String,
    pub desc: String,
    #[allow(dead_code)]
    pub range: String,
    pub glyph: String,
    pub loaded: bool,
}

impl WeatherData {
    pub fn fallback(city: &str) -> Self {
        let label = if city.trim().is_empty() { "本地" } else { city.trim() };
        Self {
            city: label.to_string(),
            temp_c: "--°".to_string(),
            desc: "点击刷新天气".to_string(),
            range: "最高 --° · 最低 --°".to_string(),
            glyph: "☀".to_string(),
            loaded: false,
        }
    }
}

struct WeatherCacheEntry {
    data: WeatherData,
    fetched_at: Instant,
    in_flight: bool,
    waiters: Vec<(usize, u32)>,
}

static WEATHER_CACHE: OnceLock<Mutex<HashMap<String, WeatherCacheEntry>>> = OnceLock::new();

fn weather_cache() -> &'static Mutex<HashMap<String, WeatherCacheEntry>> {
    WEATHER_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn normalize_weather_city(city: &str) -> String {
    city.trim().to_string()
}

pub fn strip_cn_admin_suffix(city: &str) -> Option<String> {
    let trimmed = city.trim();
    if trimmed.chars().count() < 3 {
        return None;
    }
    for suffix in ['市', '区', '县'] {
        if let Some(stripped) = trimmed.strip_suffix(suffix) {
            let clean = stripped.trim();
            if clean.chars().count() >= 2 {
                return Some(clean.to_string());
            }
        }
    }
    None
}

fn push_unique_waiter(waiters: &mut Vec<(usize, u32)>, hwnd: usize, msg: u32) {
    if hwnd == 0 {
        return;
    }
    if !waiters.iter().any(|&(h, m)| h == hwnd && m == msg) {
        waiters.push((hwnd, msg));
    }
}

pub fn cached_weather(city: &str) -> WeatherData {
    let key = normalize_weather_city(city).to_ascii_lowercase();
    if let Ok(guard) = weather_cache().lock() {
        if let Some(entry) = guard.get(&key) {
            return entry.data.clone();
        }
    }
    WeatherData::fallback(city)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WeatherRequestPlan {
    FetchNow,
    JoinedInFlight,
    CacheHitNotify,
}

fn plan_weather_request_in_map(
    map: &mut HashMap<String, WeatherCacheEntry>,
    city: &str,
    force: bool,
    notify_hwnd: usize,
    notify_msg: u32,
) -> WeatherRequestPlan {
    let normalized = normalize_weather_city(city);
    let key = normalized.to_ascii_lowercase();
    if let Some(entry) = map.get_mut(&key) {
        if entry.in_flight {
            push_unique_waiter(&mut entry.waiters, notify_hwnd, notify_msg);
            return WeatherRequestPlan::JoinedInFlight;
        }
        if !force
            && entry.data.loaded
            && entry.fetched_at.elapsed() < Duration::from_secs(25 * 60)
        {
            return WeatherRequestPlan::CacheHitNotify;
        }
        entry.in_flight = true;
        entry.waiters.clear();
        push_unique_waiter(&mut entry.waiters, notify_hwnd, notify_msg);
        WeatherRequestPlan::FetchNow
    } else {
        let mut waiters = Vec::new();
        push_unique_waiter(&mut waiters, notify_hwnd, notify_msg);
        map.insert(
            key,
            WeatherCacheEntry {
                data: WeatherData::fallback(&normalized),
                fetched_at: Instant::now() - Duration::from_secs(3600),
                in_flight: true,
                waiters,
            },
        );
        WeatherRequestPlan::FetchNow
    }
}

pub fn request_weather_async(city: &str, force: bool, notify_hwnd: usize, notify_msg: u32) {
    let trimmed = normalize_weather_city(city);
    let key = trimmed.to_ascii_lowercase();
    let plan = {
        let Ok(mut guard) = weather_cache().lock() else {
            return;
        };
        plan_weather_request_in_map(&mut guard, &trimmed, force, notify_hwnd, notify_msg)
    };
    match plan {
        WeatherRequestPlan::JoinedInFlight => return,
        WeatherRequestPlan::CacheHitNotify => {
            if notify_hwnd != 0 {
                unsafe {
                    PostMessageW(notify_hwnd as HWND, notify_msg, 0 as WPARAM, 0);
                }
            }
            return;
        }
        WeatherRequestPlan::FetchNow => {}
    }

    std::thread::spawn(move || {
        let fetched = fetch_weather_with_fallback(&trimmed);
        let waiters = if let Ok(mut guard) = weather_cache().lock() {
            let mut prev_waiters = guard
                .get_mut(&key)
                .map(|e| core::mem::take(&mut e.waiters))
                .unwrap_or_default();
            push_unique_waiter(&mut prev_waiters, notify_hwnd, notify_msg);
            if let Some(f) = fetched {
                guard.insert(
                    key,
                    WeatherCacheEntry {
                        data: f,
                        fetched_at: Instant::now(),
                        in_flight: false,
                        waiters: Vec::new(),
                    },
                );
            } else if let Some(entry) = guard.get_mut(&key) {
                entry.in_flight = false;
                entry.fetched_at = Instant::now() - Duration::from_secs(20 * 60);
            }
            prev_waiters
        } else if notify_hwnd != 0 {
            vec![(notify_hwnd, notify_msg)]
        } else {
            Vec::new()
        };
        for (h, m) in waiters {
            if h != 0 {
                unsafe {
                    PostMessageW(h as HWND, m, 0 as WPARAM, 0);
                }
            }
        }
    });
}

fn percent_encode_utf8(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(*b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn winhttp_get_https(host_name: &str, path: &str, timeout_ms: i32) -> Option<String> {
    unsafe {
        let ua = to_wide_z("DeskPilot/1.0");
        let sess = WinHttpOpen(ua.as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, null(), null(), 0);
        if sess.is_null() {
            return None;
        }
        WinHttpSetTimeouts(sess, timeout_ms, timeout_ms, timeout_ms, timeout_ms);
        let host = to_wide_z(host_name);
        let conn = WinHttpConnect(sess, host.as_ptr(), 443, 0);
        if conn.is_null() {
            WinHttpCloseHandle(sess);
            return None;
        }
        let verb = to_wide_z("GET");
        let path_w = to_wide_z(path);
        let req = WinHttpOpenRequest(
            conn,
            verb.as_ptr(),
            path_w.as_ptr(),
            null(),
            null(),
            null(),
            WINHTTP_FLAG_SECURE,
        );
        if req.is_null() {
            WinHttpCloseHandle(conn);
            WinHttpCloseHandle(sess);
            return None;
        }
        let mut status_code = 0u32;
        let mut status_len = core::mem::size_of::<u32>() as u32;
        let mut index = 0u32;
        let got_resp = WinHttpSendRequest(req, null(), 0, null(), 0, 0, 0) != 0
            && WinHttpReceiveResponse(req, null_mut()) != 0
            && WinHttpQueryHeaders(
                req,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                null(),
                &mut status_code as *mut u32 as *mut c_void,
                &mut status_len,
                &mut index,
            ) != 0
            && status_code == 200;

        let mut raw = Vec::new();
        if got_resp {
            let mut avail = 0u32;
            while WinHttpQueryDataAvailable(req, &mut avail) != 0 && avail > 0 {
                let mut chunk = vec![0u8; avail.min(65536) as usize];
                let mut read = 0u32;
                if WinHttpReadData(
                    req,
                    chunk.as_mut_ptr() as *mut c_void,
                    chunk.len() as u32,
                    &mut read,
                ) == 0
                    || read == 0
                {
                    break;
                }
                raw.extend_from_slice(&chunk[..read as usize]);
                if raw.len() > 512 * 1024 {
                    break;
                }
            }
        }
        WinHttpCloseHandle(req);
        WinHttpCloseHandle(conn);
        WinHttpCloseHandle(sess);
        if !got_resp || raw.is_empty() {
            return None;
        }
        Some(String::from_utf8_lossy(&raw).into_owned())
    }
}

fn fetch_wttr_single(city: &str, display_city: &str) -> Option<WeatherData> {
    let path = if city.is_empty() {
        "/?format=j1&lang=zh".to_string()
    } else {
        format!("/{}?format=j1&lang=zh", percent_encode_utf8(city))
    };
    let json = winhttp_get_https("wttr.in", &path, 6000)?;
    parse_wttr_json(&json, display_city)
}

fn fetch_wttr_blocking(city: &str) -> Option<WeatherData> {
    let clean = normalize_weather_city(city);
    if let Some(w) = fetch_wttr_single(&clean, &clean) {
        return Some(w);
    }
    if let Some(shorter) = strip_cn_admin_suffix(&clean) {
        return fetch_wttr_single(&shorter, &clean);
    }
    None
}

fn extract_json_obj_slice<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("\"{}\"", key);
    let idx = json.find(&needle)?;
    let rest = &json[idx + needle.len()..];
    let colon = rest.find(':')?;
    let after = rest[colon + 1..].trim_start();
    if !after.starts_with('{') {
        return None;
    }
    let mut depth = 0i32;
    let mut in_str = false;
    let mut esc = false;
    for (i, ch) in after.char_indices() {
        if in_str {
            if esc {
                esc = false;
            } else if ch == '\\' {
                esc = true;
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        match ch {
            '"' => in_str = true,
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&after[..=i]);
                }
            }
            _ => {}
        }
    }
    None
}

fn find_json_num_in_slice(slice: &str, key: &str) -> Option<f64> {
    let needle = format!("\"{}\"", key);
    let idx = slice.find(&needle)?;
    let rest = &slice[idx + needle.len()..];
    let colon = rest.find(':')?;
    let after = rest[colon + 1..].trim_start();
    let end = after
        .find(|c: char| !c.is_ascii_digit() && c != '-' && c != '.' && c != 'e' && c != 'E' && c != '+')
        .unwrap_or(after.len());
    if end == 0 {
        return None;
    }
    after[..end].parse::<f64>().ok().filter(|v| v.is_finite())
}

fn find_json_first_array_num(slice: &str, key: &str) -> Option<f64> {
    let needle = format!("\"{}\"", key);
    let idx = slice.find(&needle)?;
    let rest = &slice[idx + needle.len()..];
    let colon = rest.find(':')?;
    let after = rest[colon + 1..].trim_start().strip_prefix('[')?.trim_start();
    let end = after
        .find(|c: char| !c.is_ascii_digit() && c != '-' && c != '.' && c != 'e' && c != 'E' && c != '+')
        .unwrap_or(after.len());
    if end == 0 {
        return None;
    }
    after[..end].parse::<f64>().ok().filter(|v| v.is_finite())
}

pub fn parse_open_meteo_geocode_json(json: &str) -> Option<(f64, f64, String)> {
    let results_idx = json.find("\"results\"")?;
    let after_results = &json[results_idx..];
    let lat = find_json_num_in_slice(after_results, "latitude")?;
    let lon = find_json_num_in_slice(after_results, "longitude")?;
    let name = find_wttr_str(after_results, "name").unwrap_or_default();
    Some((lat, lon, name))
}

fn wmo_weather_code_zh_and_glyph(code: i32) -> (&'static str, &'static str) {
    match code {
        0 => ("晴", "☀"),
        1 | 2 => ("晴间多云", "⛅"),
        3 => ("阴", "⛅"),
        45 | 48 => ("大雾", "🌫"),
        51 | 53 | 55 | 56 | 57 => ("毛毛雨", "🌧"),
        61 | 80 => ("小雨", "🌧"),
        63 | 81 => ("中雨", "🌧"),
        65 | 82 => ("大雨", "🌧"),
        66 | 67 => ("冻雨", "🌧"),
        71 | 85 => ("小雪", "❄"),
        73 => ("中雪", "❄"),
        75 | 77 | 86 => ("大雪", "❄"),
        95 | 96 | 99 => ("雷阵雨", "⛈"),
        _ => ("多云", "⛅"),
    }
}

pub fn parse_open_meteo_forecast_json(json: &str, city_label: &str) -> Option<WeatherData> {
    let current = extract_json_obj_slice(json, "current")?;
    let temp = find_json_num_in_slice(current, "temperature_2m")?;
    let wmo = find_json_num_in_slice(current, "weather_code")
        .map(|v| v.round() as i32)
        .unwrap_or(1);
    let (desc, glyph) = wmo_weather_code_zh_and_glyph(wmo);

    let daily = extract_json_obj_slice(json, "daily");
    let max_t = daily
        .and_then(|d| find_json_first_array_num(d, "temperature_2m_max"))
        .map(|v| format!("{}", v.round() as i32))
        .unwrap_or_else(|| "--".to_string());
    let min_t = daily
        .and_then(|d| find_json_first_array_num(d, "temperature_2m_min"))
        .map(|v| format!("{}", v.round() as i32))
        .unwrap_or_else(|| "--".to_string());

    let area = if city_label.trim().is_empty() {
        "本地".to_string()
    } else {
        city_label.trim().to_string()
    };

    Some(WeatherData {
        city: area,
        temp_c: format!("{}°", temp.round() as i32),
        desc: desc.to_string(),
        range: format!("最高 {}° · 最低 {}°", max_t, min_t),
        glyph: glyph.to_string(),
        loaded: true,
    })
}

fn fetch_open_meteo_blocking(city: &str) -> Option<WeatherData> {
    let clean = normalize_weather_city(city);
    if clean.is_empty() {
        return None;
    }
    let geo_path = format!(
        "/v1/search?name={}&count=1&language=zh",
        percent_encode_utf8(&clean)
    );
    let geo = winhttp_get_https("geocoding-api.open-meteo.com", &geo_path, 6000)
        .and_then(|j| parse_open_meteo_geocode_json(&j))
        .or_else(|| {
            let shorter = strip_cn_admin_suffix(&clean)?;
            let retry_path = format!(
                "/v1/search?name={}&count=1&language=zh",
                percent_encode_utf8(&shorter)
            );
            let j = winhttp_get_https("geocoding-api.open-meteo.com", &retry_path, 6000)?;
            parse_open_meteo_geocode_json(&j)
        })?;

    let (lat, lon, resolved_name) = geo;
    let forecast_path = format!(
        "/v1/forecast?latitude={:.4}&longitude={:.4}&current=temperature_2m,weather_code&daily=temperature_2m_max,temperature_2m_min&timezone=auto",
        lat, lon
    );
    let forecast_json = winhttp_get_https("api.open-meteo.com", &forecast_path, 6000)?;
    let label = if clean.is_empty() {
        resolved_name
    } else {
        clean
    };
    parse_open_meteo_forecast_json(&forecast_json, &label)
}

fn fetch_weather_with_fallback(city: &str) -> Option<WeatherData> {
    if let Some(w) = fetch_wttr_blocking(city) {
        return Some(w);
    }
    fetch_open_meteo_blocking(city)
}

pub(crate) fn parse_night_light_registry_bytes(data: &[u8]) -> Option<bool> {
    if data.len() < 20 {
        return None;
    }
    if data.len() > 24 && data[23] == 0x10 && data[24] == 0x00 {
        return Some(true);
    }
    match data[18] {
        0x15 => Some(true),
        0x13 => Some(false),
        _ => None,
    }
}

/// Reads the live Windows Night Light (蓝光减弱) enabled state from the CloudStore registry key.
#[allow(dead_code)]
pub fn query_windows_night_light_enabled() -> Option<bool> {
    let subkey = to_wide_z(
        r"Software\Microsoft\Windows\CurrentVersion\CloudStore\Store\DefaultAccount\Current\default$windows.data.bluelightreduction.bluelightreductionstate\windows.data.bluelightreduction.bluelightreductionstate",
    );
    let val_name = to_wide_z("Data");
    unsafe {
        let mut hkey: HKEY = null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) != 0
            || hkey.is_null()
        {
            return None;
        }
        let mut reg_type = 0u32;
        let mut buf = [0u8; 256];
        let mut len = buf.len() as u32;
        let rc = RegQueryValueExW(
            hkey,
            val_name.as_ptr(),
            null_mut(),
            &mut reg_type,
            buf.as_mut_ptr(),
            &mut len,
        );
        let _ = RegCloseKey(hkey);
        if rc != 0 || reg_type != REG_BINARY {
            return None;
        }
        parse_night_light_registry_bytes(&buf[..(len as usize).min(buf.len())])
    }
}

fn find_wttr_str(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{}\"", key);
    let idx = json.find(&needle)?;
    let rest = &json[idx + needle.len()..];
    let colon = rest.find(':')?;
    let v = rest[colon + 1..].trim_start();
    if let Some(after_q) = v.strip_prefix('"') {
        let end = after_q.find('"')?;
        return Some(after_q[..end].trim().to_string());
    }
    if v.starts_with('[') {
        let val_idx = v.find("\"value\"")?;
        let val_rest = &v[val_idx + 7..];
        let c2 = val_rest.find(':')?;
        let v2 = val_rest[c2 + 1..].trim_start();
        let after_q = v2.strip_prefix('"')?;
        let end = after_q.find('"')?;
        return Some(after_q[..end].trim().to_string());
    }
    None
}

pub fn parse_wttr_json(json: &str, city_query: &str) -> Option<WeatherData> {
    let temp = find_wttr_str(json, "temp_C")?;
    let max_t = find_wttr_str(json, "maxtempC").unwrap_or_else(|| "--".to_string());
    let min_t = find_wttr_str(json, "mintempC").unwrap_or_else(|| "--".to_string());
    let raw_desc = find_wttr_str(json, "lang_zh")
        .or_else(|| find_wttr_str(json, "weatherDesc"))
        .unwrap_or_else(|| "晴".to_string());
    let desc = translate_weather_desc_to_zh(&raw_desc);
    let area = if city_query.trim().is_empty() {
        find_wttr_str(json, "areaName").unwrap_or_else(|| "本地".to_string())
    } else {
        city_query.trim().to_string()
    };
    let glyph = if desc.contains('雷') {
        "⛈"
    } else if desc.contains('雪') {
        "❄"
    } else if desc.contains('雨') {
        "🌧"
    } else if desc.contains('雾') || desc.contains('霾') {
        "🌫"
    } else if desc.contains('阴') || desc.contains("多云") {
        "⛅"
    } else {
        "☀"
    };
    Some(WeatherData {
        city: area,
        temp_c: format!("{}°", temp),
        desc,
        range: format!("最高 {}° · 最低 {}°", max_t, min_t),
        glyph: glyph.to_string(),
        loaded: true,
    })
}

pub fn translate_weather_desc_to_zh(raw: &str) -> String {
    let s = raw.trim();
    if s.is_empty() {
        return "晴".to_string();
    }
    if s.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)) {
        return s.to_string();
    }
    let low = s.to_ascii_lowercase();
    match low.as_str() {
        "sunny" => "晴",
        "clear" => "晴朗",
        "partly cloudy" | "partly sunny" => "晴间多云",
        "cloudy" | "mostly cloudy" => "多云",
        "overcast" => "阴",
        "mist" => "薄雾",
        "fog" | "freezing fog" => "大雾",
        "haze" => "霾",
        "light rain" | "light drizzle" | "patchy light rain" => "小雨",
        "moderate rain" | "rain" => "中雨",
        "heavy rain" | "torrential rain shower" => "大雨",
        "light snow" | "patchy light snow" => "小雪",
        "moderate snow" | "snow" => "中雪",
        "heavy snow" | "blizzard" => "大雪",
        "sleet" | "light sleet" => "雨夹雪",
        _ if low.contains("thunder") => "雷阵雨",
        _ if low.contains("shower") && low.contains("rain") => "阵雨",
        _ if low.contains("drizzle") => "毛毛雨",
        _ if low.contains("heavy") && low.contains("rain") => "大雨",
        _ if low.contains("light") && low.contains("rain") => "小雨",
        _ if low.contains("rain") => "有雨",
        _ if low.contains("snow") => "降雪",
        _ if low.contains("sleet") => "雨夹雪",
        _ if low.contains("fog") || low.contains("mist") => "有雾",
        _ if low.contains("haze") || low.contains("smoke") => "霾",
        _ if low.contains("overcast") => "阴",
        _ if low.contains("partly") && low.contains("cloud") => "晴间多云",
        _ if low.contains("cloud") => "多云",
        _ if low.contains("clear") || low.contains("sun") => "晴",
        _ => return s.to_string(),
    }
    .to_string()
}

// --- Active-Only Win32 CPU / MEM / GPU / Net Sampler ---

#[derive(Debug, Clone, Copy, Default)]
pub struct TelemetrySnapshot {
    pub cpu_percent: i32,
    pub gpu_percent: i32,
    pub mem_percent: i32,
    pub up_kbps: f64,
    pub down_kbps: f64,
}

#[repr(C)]
struct PdhFmtCounterValueItemDouble {
    sz_name: *const u16,
    fmt_status: u32,
    _pad: u32,
    double_value: f64,
}

type FnPdhOpenQueryW = unsafe extern "system" fn(*const u16, usize, *mut isize) -> i32;
type FnPdhAddEnglishCounterW =
    unsafe extern "system" fn(isize, *const u16, usize, *mut isize) -> i32;
type FnPdhCollectQueryData = unsafe extern "system" fn(isize) -> i32;
type FnPdhGetFormattedCounterArrayW =
    unsafe extern "system" fn(isize, u32, *mut u32, *mut u32, *mut c_void) -> i32;
type FnPdhCloseQuery = unsafe extern "system" fn(isize) -> i32;

const PDH_FMT_DOUBLE: u32 = 0x0000_0200;
const PDH_MORE_DATA: i32 = -2147481646i32; // 0x800007D2

struct PdhGpuState {
    hmod: HMODULE,
    query: isize,
    counter: isize,
    fn_collect: FnPdhCollectQueryData,
    fn_get_array: FnPdhGetFormattedCounterArrayW,
    fn_close: FnPdhCloseQuery,
    buf: Vec<u8>,
}

unsafe impl Send for PdhGpuState {}

impl Drop for PdhGpuState {
    fn drop(&mut self) {
        unsafe {
            if self.query != 0 {
                (self.fn_close)(self.query);
                self.query = 0;
            }
            if !self.hmod.is_null() {
                FreeLibrary(self.hmod);
                self.hmod = null_mut();
            }
        }
    }
}

impl PdhGpuState {
    fn try_open() -> Option<Self> {
        unsafe {
            let dll = to_wide_z("pdh.dll");
            let hmod = LoadLibraryW(dll.as_ptr());
            if hmod.is_null() {
                return None;
            }
            struct HmodGuard(HMODULE);
            impl Drop for HmodGuard {
                fn drop(&mut self) {
                    if !self.0.is_null() {
                        unsafe { FreeLibrary(self.0) };
                    }
                }
            }
            let mut hmod_guard = HmodGuard(hmod);

            let p_open = GetProcAddress(hmod, b"PdhOpenQueryW\0".as_ptr())?;
            let p_add = GetProcAddress(hmod, b"PdhAddEnglishCounterW\0".as_ptr())?;
            let p_collect = GetProcAddress(hmod, b"PdhCollectQueryData\0".as_ptr())?;
            let p_arr = GetProcAddress(hmod, b"PdhGetFormattedCounterArrayW\0".as_ptr())?;
            let p_close = GetProcAddress(hmod, b"PdhCloseQuery\0".as_ptr())?;

            let fn_open: FnPdhOpenQueryW = core::mem::transmute(p_open);
            let fn_add: FnPdhAddEnglishCounterW = core::mem::transmute(p_add);
            let fn_collect: FnPdhCollectQueryData = core::mem::transmute(p_collect);
            let fn_get_array: FnPdhGetFormattedCounterArrayW = core::mem::transmute(p_arr);
            let fn_close: FnPdhCloseQuery = core::mem::transmute(p_close);

            let mut query = 0isize;
            if fn_open(null(), 0, &mut query) != 0 || query == 0 {
                return None;
            }
            let mut counter = 0isize;
            let path = to_wide_z(r"\GPU Engine(*)\Utilization Percentage");
            if fn_add(query, path.as_ptr(), 0, &mut counter) != 0 || counter == 0 {
                fn_close(query);
                return None;
            }
            let _ = fn_collect(query);
            hmod_guard.0 = null_mut();
            Some(Self {
                hmod,
                query,
                counter,
                fn_collect,
                fn_get_array,
                fn_close,
                buf: Vec::with_capacity(8192),
            })
        }
    }

    fn sample(&mut self) -> Option<i32> {
        unsafe {
            if (self.fn_collect)(self.query) != 0 {
                return None;
            }
            let mut buf_sz = 0u32;
            let mut count = 0u32;
            let status = (self.fn_get_array)(
                self.counter,
                PDH_FMT_DOUBLE,
                &mut buf_sz,
                &mut count,
                null_mut(),
            );
            if status != PDH_MORE_DATA || buf_sz == 0 {
                return Some(0);
            }
            self.buf.resize(buf_sz as usize, 0);
            if (self.fn_get_array)(
                self.counter,
                PDH_FMT_DOUBLE,
                &mut buf_sz,
                &mut count,
                self.buf.as_mut_ptr() as *mut c_void,
            ) != 0
            {
                return None;
            }
            let items = core::slice::from_raw_parts(
                self.buf.as_ptr() as *const PdhFmtCounterValueItemDouble,
                count as usize,
            );
            let (mut s3d, mut svid, mut scpy, mut scmp) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
            for it in items {
                if it.fmt_status != 0 || !it.double_value.is_finite() || it.double_value <= 0.0 {
                    continue;
                }
                if it.sz_name.is_null() {
                    continue;
                }
                let mut len = 0usize;
                while *it.sz_name.add(len) != 0 && len < 260 {
                    len += 1;
                }
                let name = String::from_utf16_lossy(core::slice::from_raw_parts(it.sz_name, len))
                    .to_ascii_lowercase();
                if name.contains("engtype_3d") {
                    s3d += it.double_value;
                } else if name.contains("engtype_videodecode") {
                    svid += it.double_value;
                } else if name.contains("engtype_copy") {
                    scpy += it.double_value;
                } else if name.contains("engtype_compute") || name.contains("engtype_cuda") {
                    scmp += it.double_value;
                }
            }
            let m = s3d.max(svid).max(scpy).max(scmp);
            Some((m.round() as i32).clamp(0, 100))
        }
    }
}

#[repr(C)]
struct MibIfRow {
    wsz_name: [u16; 256],
    dw_index: u32,
    dw_type: u32,
    dw_mtu: u32,
    dw_speed: u32,
    dw_phys_addr_len: u32,
    b_phys_addr: [u8; 8],
    dw_admin_status: u32,
    dw_oper_status: u32,
    dw_last_change: u32,
    dw_in_octets: u32,
    dw_in_ucast_pkts: u32,
    dw_in_nucast_pkts: u32,
    dw_in_discards: u32,
    dw_in_errors: u32,
    dw_in_unknown_protos: u32,
    dw_out_octets: u32,
    dw_out_ucast_pkts: u32,
    dw_out_nucast_pkts: u32,
    dw_out_discards: u32,
    dw_out_errors: u32,
    dw_out_qlen: u32,
    dw_descr_len: u32,
    b_descr: [u8; 256],
}

#[repr(C)]
struct MibIfTable {
    dw_num_entries: u32,
    table: [MibIfRow; 1],
}

fn sample_net_octets() -> Option<(u64, u64)> {
    type FnGetIfTable = unsafe extern "system" fn(*mut c_void, *mut u32, i32) -> u32;
    unsafe {
        let dll = to_wide_z("iphlpapi.dll");
        let hmod = LoadLibraryW(dll.as_ptr());
        if hmod.is_null() {
            return None;
        }
        let Some(p_fn) = GetProcAddress(hmod, b"GetIfTable\0".as_ptr()) else {
            FreeLibrary(hmod);
            return None;
        };
        let get_if_table: FnGetIfTable = core::mem::transmute(p_fn);
        let mut sz = 0u32;
        let _ = get_if_table(null_mut(), &mut sz, 0);
        if sz == 0 || sz > 2 * 1024 * 1024 {
            FreeLibrary(hmod);
            return None;
        }
        let mut buf = vec![0u8; sz as usize];
        let ret = get_if_table(buf.as_mut_ptr() as *mut c_void, &mut sz, 0);
        FreeLibrary(hmod);
        if ret != 0 {
            return None;
        }
        let tbl = &*(buf.as_ptr() as *const MibIfTable);
        let n = (tbl.dw_num_entries as usize).min(128);
        let rows = core::slice::from_raw_parts(tbl.table.as_ptr(), n);
        let mut rx = 0u64;
        let mut tx = 0u64;
        for r in rows {
            // Skip loopback (24) & tunnel (131), keep operational interfaces
            if r.dw_type == 24 || r.dw_type == 131 {
                continue;
            }
            if r.dw_oper_status < 4 {
                continue;
            }
            rx = rx.saturating_add(r.dw_in_octets as u64);
            tx = tx.saturating_add(r.dw_out_octets as u64);
        }
        Some((tx, rx))
    }
}

struct PerfState {
    prev_idle: u64,
    prev_kernel: u64,
    prev_user: u64,
    has_cpu: bool,
    prev_tx: u64,
    prev_rx: u64,
    prev_net_at: Option<Instant>,
    pdh_gpu: Option<PdhGpuState>,
    gpu_unavailable: bool,
    gpu_worker_inflight: bool,
    last: TelemetrySnapshot,
    last_sample_at: Option<Instant>,
}

impl Default for PerfState {
    fn default() -> Self {
        Self {
            prev_idle: 0,
            prev_kernel: 0,
            prev_user: 0,
            has_cpu: false,
            prev_tx: 0,
            prev_rx: 0,
            prev_net_at: None,
            pdh_gpu: None,
            gpu_unavailable: false,
            gpu_worker_inflight: false,
            last: TelemetrySnapshot::default(),
            last_sample_at: None,
        }
    }
}

static PERF_STATE: OnceLock<Mutex<PerfState>> = OnceLock::new();
static GPU_PERCENT_LATEST: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
static GPU_RELEASE_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn perf_state() -> &'static Mutex<PerfState> {
    PERF_STATE.get_or_init(|| Mutex::new(PerfState::default()))
}

fn spawn_async_gpu_sample(epoch: u64) {
    let _ = std::thread::Builder::new()
        .name("dp-pdh-gpu".into())
        .spawn(move || {
            // Pull or open PDH handle outside the main UI thread so cold PDH init (~150-600ms)
            // never blocks widget/island first-frame presentation.
            let existing = perf_state()
                .lock()
                .ok()
                .and_then(|mut st| st.pdh_gpu.take());
            let mut gpu_opt = existing.or_else(PdhGpuState::try_open);
            let sample_val = gpu_opt.as_mut().and_then(|g| g.sample());
            if let Some(v) = sample_val {
                GPU_PERCENT_LATEST.store(v.clamp(0, 100), std::sync::atomic::Ordering::Relaxed);
            }
            if let Ok(mut st) = perf_state().lock() {
                st.gpu_worker_inflight = false;
                if GPU_RELEASE_GEN.load(std::sync::atomic::Ordering::Acquire) != epoch {
                    // Consumer released perf resources while we were sampling; drop PDH immediately.
                    drop(gpu_opt);
                    return;
                }
                if let Some(v) = sample_val {
                    st.last.gpu_percent = v.clamp(0, 100);
                }
                if gpu_opt.is_some() {
                    st.pdh_gpu = gpu_opt;
                } else {
                    st.gpu_unavailable = true;
                }
            }
        });
}

fn ft_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

/// Fast, strictly non-blocking telemetry snapshot (< 0.2ms on UI thread).
/// CPU/RAM/Net update immediately; PDH GPU cold initialization & collection always run
/// asynchronously on a background worker thread so first-frame render never stalls.
pub fn sample_telemetry_now() -> TelemetrySnapshot {
    let mut should_spawn_gpu = false;
    let epoch = GPU_RELEASE_GEN.load(std::sync::atomic::Ordering::Acquire);
    let snap = {
        let Ok(mut st) = perf_state().lock() else {
            return TelemetrySnapshot::default();
        };
        if let Some(t) = st.last_sample_at {
            if t.elapsed() < Duration::from_millis(850) {
                st.last.gpu_percent = GPU_PERCENT_LATEST.load(std::sync::atomic::Ordering::Relaxed);
                return st.last;
            }
        }
        st.last_sample_at = Some(Instant::now());

        unsafe {
            let mut fi: FILETIME = core::mem::zeroed();
            let mut fk: FILETIME = core::mem::zeroed();
            let mut fu: FILETIME = core::mem::zeroed();
            if GetSystemTimes(&mut fi, &mut fk, &mut fu) != 0 {
                let id = ft_u64(fi);
                let ke = ft_u64(fk);
                let us = ft_u64(fu);
                if st.has_cpu {
                    let d_idle = id.saturating_sub(st.prev_idle);
                    let d_tot = ke.saturating_sub(st.prev_kernel) + us.saturating_sub(st.prev_user);
                    if d_tot > 0 {
                        let pct = ((100.0 * (d_tot.saturating_sub(d_idle) as f64)) / (d_tot as f64))
                            .round() as i32;
                        st.last.cpu_percent = pct.clamp(0, 100);
                    }
                }
                st.prev_idle = id;
                st.prev_kernel = ke;
                st.prev_user = us;
                st.has_cpu = true;
            }

            let mut ms: MEMORYSTATUSEX = core::mem::zeroed();
            ms.dwLength = core::mem::size_of::<MEMORYSTATUSEX>() as u32;
            if GlobalMemoryStatusEx(&mut ms) != 0 {
                st.last.mem_percent = (ms.dwMemoryLoad as i32).clamp(0, 100);
            }
        }

        if let Some((tx, rx)) = sample_net_octets() {
            let now = Instant::now();
            if let Some(prev_t) = st.prev_net_at {
                let sec = now.duration_since(prev_t).as_secs_f64();
                if sec > 0.1 && tx >= st.prev_tx && rx >= st.prev_rx {
                    st.last.up_kbps = ((tx - st.prev_tx) as f64 / 1024.0 / sec).max(0.0);
                    st.last.down_kbps = ((rx - st.prev_rx) as f64 / 1024.0 / sec).max(0.0);
                }
            }
            st.prev_tx = tx;
            st.prev_rx = rx;
            st.prev_net_at = Some(now);
        }

        st.last.gpu_percent = GPU_PERCENT_LATEST.load(std::sync::atomic::Ordering::Relaxed);
        if !st.gpu_unavailable && !st.gpu_worker_inflight {
            st.gpu_worker_inflight = true;
            should_spawn_gpu = true;
        }
        st.last
    };

    if should_spawn_gpu {
        spawn_async_gpu_sample(epoch);
    }
    snap
}

/// Releases PDH GPU query handles immediately when no telemetry consumer is visible.
pub fn release_perf_resources() {
    GPU_RELEASE_GEN.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    GPU_PERCENT_LATEST.store(0, std::sync::atomic::Ordering::Relaxed);
    if let Ok(mut st) = perf_state().lock() {
        st.pdh_gpu = None;
        st.gpu_unavailable = false;
        st.last_sample_at = None;
    }
}

#[allow(dead_code)]
pub fn format_speed(kbps: f64) -> String {
    if kbps >= 1024.0 {
        format!("{:.1} MB/s", kbps / 1024.0)
    } else {
        format!("{:.0} KB/s", kbps.max(0.0))
    }
}

/// Appends an anti-aliased 3-ring style gauge (`label`, track ellipse, segmented arc, center `%`)
/// into `out` for DComp presentation.
pub fn append_ring_gauge_primitives(
    out: &mut Vec<OverlayPrimitive<'_>>,
    cx: f32,
    top_y: f32,
    diameter: f32,
    label: &str,
    percent: i32,
    accent_argb: u32,
    dpi: f32,
) {
    let pct = percent.clamp(0, 100);
    let lbl_h = 15.0 * dpi;
    out.push(OverlayPrimitive::Text(OverlayRichText {
        text: label.to_string(),
        left: cx - diameter * 0.7,
        top: top_y,
        right: cx + diameter * 0.7,
        bottom: top_y + lbl_h,
        font_size: (9.8 * dpi).clamp(8.5, 16.0),
        bold: true,
        color_argb: 0xCDE2_E8F0,
        align: OverlayTextAlign::Center,
        valign_top: false,
        wrap: false,
        ellipsis: false,
    }));

    let ring_cy = top_y + lbl_h + (4.0 * dpi) + diameter * 0.5;
    let r = (diameter - 6.0 * dpi) * 0.5;
    let stroke = (5.0 * dpi).max(2.5);

    out.push(OverlayPrimitive::Ellipse(OverlayEllipse {
        cx,
        cy: ring_cy,
        rx: r,
        ry: r,
        fill_argb: 0,
        border_argb: 0x22FF_FFFF,
        border_width: stroke,
    }));

    if pct > 0 {
        let sweep_deg = (pct as f32 * 3.6).min(359.2);
        let segs = ((sweep_deg / 10.0).ceil() as usize).clamp(4, 36);
        let start_rad = -std::f32::consts::FRAC_PI_2;
        let total_rad = sweep_deg.to_radians();
        for i in 0..segs {
            let a0 = start_rad + total_rad * (i as f32 / segs as f32);
            let a1 = start_rad + total_rad * ((i + 1) as f32 / segs as f32);
            out.push(OverlayPrimitive::Line(OverlayLine {
                x1: cx + r * a0.cos(),
                y1: ring_cy + r * a0.sin(),
                x2: cx + r * a1.cos(),
                y2: ring_cy + r * a1.sin(),
                color_argb: accent_argb,
                stroke_width: stroke,
            }));
        }
    }

    out.push(OverlayPrimitive::Text(OverlayRichText {
        text: format!("{}%", pct),
        left: cx - diameter * 0.5,
        top: ring_cy - diameter * 0.35,
        right: cx + diameter * 0.5,
        bottom: ring_cy + diameter * 0.35,
        font_size: (if diameter >= 60.0 * dpi { 13.5 } else { 11.5 }) * dpi,
        bold: true,
        color_argb: 0xFFFF_FFFF,
        align: OverlayTextAlign::Center,
        valign_top: false,
        wrap: false,
        ellipsis: false,
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weather_city_normalization_and_cn_suffix_stripping() {
        assert_eq!(normalize_weather_city("  杭州市  "), "杭州市");
        assert_eq!(strip_cn_admin_suffix("杭州市").as_deref(), Some("杭州"));
        assert_eq!(strip_cn_admin_suffix("朝阳区").as_deref(), Some("朝阳"));
        assert_eq!(strip_cn_admin_suffix("桐庐县").as_deref(), Some("桐庐"));
        // Two-char names like "沙市" must not strip down to 1 char
        assert_eq!(strip_cn_admin_suffix("沙市"), None);
        assert_eq!(strip_cn_admin_suffix("Shanghai"), None);
    }

    #[test]
    fn weather_waiters_dedup_and_multi_subscriber_tracking() {
        let mut map = HashMap::new();
        assert_eq!(
            plan_weather_request_in_map(&mut map, "成都", false, 1001, 0x9001),
            WeatherRequestPlan::FetchNow
        );
        // Second subscriber for same city while in_flight joins waiters without dropping or duping
        assert_eq!(
            plan_weather_request_in_map(&mut map, " 成都 ", false, 1002, 0x9002),
            WeatherRequestPlan::JoinedInFlight
        );
        assert_eq!(
            plan_weather_request_in_map(&mut map, "成都", false, 1001, 0x9001),
            WeatherRequestPlan::JoinedInFlight
        );
        let entry = map.get_mut("成都").unwrap();
        assert_eq!(entry.waiters, vec![(1001, 0x9001), (1002, 0x9002)]);

        // Fresh loaded cache returns CacheHitNotify when force=false
        entry.in_flight = false;
        entry.data.loaded = true;
        entry.fetched_at = Instant::now();
        assert_eq!(
            plan_weather_request_in_map(&mut map, "成都", false, 1003, 0x9003),
            WeatherRequestPlan::CacheHitNotify
        );
    }

    #[test]
    fn parses_wttr_and_open_meteo_json_and_night_light_bytes() {
        let wttr = r#"{"current_condition":[{"temp_C":"24","lang_zh":[{"value":"晴间多云"}]}],"weather":[{"maxtempC":"27","mintempC":"16"}],"nearest_area":[{"areaName":[{"value":"Hangzhou"}]}]}"#;
        let w1 = parse_wttr_json(wttr, "杭州市").expect("wttr parse");
        assert_eq!(w1.city, "杭州市");
        assert_eq!(w1.temp_c, "24°");
        assert_eq!(w1.desc, "晴间多云");
        assert_eq!(w1.range, "最高 27° · 最低 16°");

        let geo_json = r#"{"results":[{"id":1808926,"name":"杭州市","latitude":30.29365,"longitude":120.16142}]}"#;
        let (lat, lon, gname) = parse_open_meteo_geocode_json(geo_json).expect("open-meteo geocode");
        assert!((lat - 30.29365).abs() < 1e-4);
        assert!((lon - 120.16142).abs() < 1e-4);
        assert_eq!(gname, "杭州市");

        // Ensure "current_units":{"temperature_2m":"°C"} does not fool current parser
        let forecast = r#"{"current_units":{"temperature_2m":"°C","weather_code":"wmo code"},"current":{"time":"2026-12-28T14:00","temperature_2m":19.6,"weather_code":61},"daily":{"temperature_2m_max":[22.3],"temperature_2m_min":[11.8]}}"#;
        let w2 = parse_open_meteo_forecast_json(forecast, "杭州市").expect("open-meteo forecast");
        assert_eq!(w2.city, "杭州市");
        assert_eq!(w2.temp_c, "20°");
        assert_eq!(w2.desc, "小雨");
        assert_eq!(w2.glyph, "🌧");
        assert_eq!(w2.range, "最高 22° · 最低 12°");

        let mut on_blob = [0u8; 43];
        on_blob[18] = 0x15;
        on_blob[23] = 0x10;
        on_blob[24] = 0x00;
        assert_eq!(parse_night_light_registry_bytes(&on_blob), Some(true));

        let mut off_blob = [0u8; 41];
        off_blob[18] = 0x13;
        assert_eq!(parse_night_light_registry_bytes(&off_blob), Some(false));
        assert_eq!(parse_night_light_registry_bytes(&[0u8; 8]), None);
    }
}
