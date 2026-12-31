//! Cleanup Radar (6 Kleaner Engines), Loose-File Smart Organizer, and `transactions.json`
//! crash-safe undo stack — 1:1 pure-Rust port of DeskPilot's C# `DesktopEngine.Cleanup.cs`.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, GetFileAttributesW,
    INVALID_FILE_ATTRIBUTES, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, REG_EXPAND_SZ, REG_SZ, REG_VALUE_TYPE, RegCloseKey,
    RegOpenKeyExW, RegQueryValueExW,
};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Shell::{
    FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, SHFILEOPSTRUCTW,
    SHFileOperationW, SHQUERYRBINFO, SHQueryRecycleBinW,
};
use windows::core::PCWSTR;

use crate::desktop_scan::{
    CleanupDesktopItem, classify_file_type_group, format_bytes, is_archive_ext,
    is_new_text_document_name, is_parenthesized_digits, is_path_self_project,
    is_unsafe_recycle_target, normalize_path_key, notify_desktop_dir_changed,
    strip_suffix_ignore_ascii_case, user_desktop_dir,
};
use crate::maintenance_store::{JunkCategoryInfo, JunkGroup, startup_junk};

const MAX_TRANSACTIONS: usize = 100;
const LARGE_COLD_THRESHOLD_BYTES: u64 = 80 * 1024 * 1024;
const RADAR_JUNK_SCAN_MAX_FILES: u64 = 15_000;
const RADAR_JUNK_SCAN_TIMEOUT_MS: u32 = 300;

/// Virtual URI prefix identifying curated system-junk / Recycle Bin entries in Cleanup Radar.
pub const SYSTEM_JUNK_PATH_PREFIX: &str = "deskpilot-junk://";

#[inline]
pub fn is_system_junk_path(path: &str) -> bool {
    path.trim()
        .to_ascii_lowercase()
        .starts_with(SYSTEM_JUNK_PATH_PREFIX)
}

static TX_SEQ: AtomicU64 = AtomicU64::new(1);

/// Canonical managed loose-file archive folder names created on the user desktop.
pub const MANAGED_ARCHIVE_FOLDERS: [&str; 6] = [
    "【散落图片与素材】",
    "【文档与表格】",
    "【电商表格与关键词】",
    "【压缩包归档】",
    "【开发与抓包临时】",
    "【其他散落文件】",
];

/// Severity level for a Cleanup Radar finding, ordered from highest to lowest priority.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CleanupSeverity {
    Critical,
    Security,
    Recommended,
    Review,
    Optimize,
}

impl CleanupSeverity {
    #[inline]
    pub const fn rank(self) -> usize {
        match self {
            Self::Critical => 0,
            Self::Security => 1,
            Self::Recommended => 2,
            Self::Review => 3,
            Self::Optimize => 4,
        }
    }

    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Critical => "critical",
            Self::Security => "security",
            Self::Recommended => "recommended",
            Self::Review => "review",
            Self::Optimize => "optimize",
        }
    }

    #[inline]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Critical => "立即可清",
            Self::Security => "安全预警",
            Self::Recommended => "推荐清理",
            Self::Review => "待确认",
            Self::Optimize => "空间优化",
        }
    }
}

/// Safe action recommended for a Cleanup Radar finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CleanupSafeAction {
    Recycle,
    Inspect,
    SecureMove,
    Archive,
}

impl CleanupSafeAction {
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Recycle => "recycle",
            Self::Inspect => "inspect",
            Self::SecureMove => "secure_move",
            Self::Archive => "archive",
        }
    }
}

/// Single diagnostic finding produced by Cleanup Radar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupFinding {
    pub id: String,
    pub engine: String,
    pub severity: CleanupSeverity,
    pub safe_action: CleanupSafeAction,
    pub item_id: String,
    pub item_name: String,
    pub full_path: String,
    /// Optional Explorer reveal target (defaults to `full_path` for desktop items,
    /// or cache folder / `shell:RecycleBinFolder` for system junk items).
    pub reveal_path: String,
    pub title: String,
    pub what_is_it: String,
    pub why_cleanable: String,
    pub impact: String,
    pub reclaim_bytes: u64,
}

/// Aggregated Cleanup Radar report matching DeskPilot's C# `CleanupSummary`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CleanupSummary {
    pub health_score: u32,
    pub total_desktop_items: usize,
    pub total_reclaim_bytes: u64,
    /// Total bytes occupied by large desktop folders / media (`Optimize` findings).
    pub optimize_total_bytes: u64,
    /// Counts indexed by `CleanupSeverity::rank()`:
    /// `[Critical, Security, Recommended, Review, Optimize]`.
    pub counts: [usize; 5],
    pub findings: Vec<CleanupFinding>,
}

/// Planned loose-file archive move entry for Tab 2 (`LooseFiles`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LooseFilePlanItem {
    pub item_id: String,
    pub item_name: String,
    pub source_path: String,
    pub target_folder_name: String,
    pub target_path: String,
    pub file_type_group: String,
    pub file_type_label: String,
    pub size_bytes: u64,
    pub selected: bool,
}

/// Single operation entry inside `%APPDATA%\DeskPilot\transactions.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransactionEntry {
    #[serde(rename = "SourcePath", default)]
    pub source_path: String,
    #[serde(rename = "TargetPath", default)]
    pub target_path: String,
    #[serde(rename = "Action", default)]
    pub action: String,
    #[serde(rename = "Ok", default)]
    pub ok: bool,
    #[serde(rename = "Error", default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Transaction batch record compatible 1:1 with C# `TransactionRecord` in `transactions.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransactionRecord {
    #[serde(rename = "Id", default)]
    pub id: String,
    #[serde(rename = "Timestamp", default)]
    pub timestamp: String,
    #[serde(rename = "Title", default)]
    pub title: String,
    #[serde(rename = "Type", default)]
    pub tx_type: String,
    #[serde(rename = "Entries", default)]
    pub entries: Vec<TransactionEntry>,
    #[serde(rename = "Undone", default)]
    pub undone: bool,
    #[serde(rename = "UndoneAt", default, skip_serializing_if = "Option::is_none")]
    pub undone_at: Option<String>,
}

// ============================================================================
// Tab 1: Cleanup Radar (6 Kleaner Engines + Large Cold Optimizer)
// ============================================================================

/// Runs all 6 Cleanup Radar engines + large-cold detector on scanned desktop items.
pub fn analyze_cleanup(items: &[CleanupDesktopItem]) -> CleanupSummary {
    analyze_cleanup_with_system_junk(items, &[], &HashSet::new())
}

/// Runs desktop Kleaner engines AND fuses non-empty curated system-junk + Windows Recycle Bin
/// categories into a unified Cleanup Radar summary (strictly respecting `protected_paths`).
pub fn analyze_cleanup_with_system_junk(
    items: &[CleanupDesktopItem],
    system_junk: &[JunkCategoryInfo],
    protected_paths: &HashSet<String>,
) -> CleanupSummary {
    let mut summary = CleanupSummary {
        total_desktop_items: items.len(),
        ..Default::default()
    };

    let active: Vec<&CleanupDesktopItem> = items
        .iter()
        .filter(|i| !i.is_protected && !i.is_self_project)
        .collect();

    let dir_names: BTreeSet<String> = items
        .iter()
        .filter(|i| i.kind == "directory")
        .map(|i| i.name.to_ascii_lowercase())
        .collect();

    // All desktop entry names (lowercased) for duplicate-numbered sibling detection.
    let all_names_lower: HashSet<String> = items
        .iter()
        .map(|i| i.name.to_ascii_lowercase())
        .collect();

    // Engine 1: broken_shortcut (Critical, Recycle)
    for it in active.iter().copied().filter(|i| i.is_broken_shortcut) {
        let target_disp = it
            .shortcut_target
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("未知路径");
        summary.findings.push(make_finding(
            it,
            CleanupSeverity::Critical,
            "broken_shortcut",
            "失效快捷方式（目标已丢失）".to_string(),
            format!("桌面快捷方式，指向 {target_disp}。"),
            "目标程序或目录已不存在，双击无法打开，属于纯残留死链图标。".to_string(),
            "移入回收站仅清理该无效图标，不影响任何软件或数据。".to_string(),
            it.size_bytes,
            CleanupSafeAction::Recycle,
        ));
    }

    // Engine 2: empty_item (Critical, Recycle)
    for it in active
        .iter()
        .copied()
        .filter(|i| i.is_empty && i.kind != "shortcut")
    {
        let is_dir = it.kind == "directory";
        let title = if is_dir {
            "纯空文件夹（无有效文件）"
        } else {
            "0 字节空白文件"
        };
        let what = if is_dir {
            if it.top_children.is_empty() {
                "桌面空目录。".to_string()
            } else {
                let sample: Vec<&str> = it.top_children.iter().take(3).map(String::as_str).collect();
                format!("桌面空目录（仅含空子目录 {}）。", sample.join(", "))
            }
        } else {
            format!("大小为 0 字节的空白 {} 文件。", it.extension)
        };
        summary.findings.push(make_finding(
            it,
            CleanupSeverity::Critical,
            "empty_item",
            title.to_string(),
            what,
            "内部没有任何实际数据，白白占掉 1 个桌面格子。".to_string(),
            "安全移入回收站，零数据损失。".to_string(),
            it.size_bytes,
            CleanupSafeAction::Recycle,
        ));
    }

    // Engine 3: duplicate_shortcut (Recommended, Recycle)
    let mut fam_map: HashMap<String, Vec<&CleanupDesktopItem>> = HashMap::new();
    for it in active
        .iter()
        .copied()
        .filter(|i| i.kind == "shortcut" && !i.is_broken_shortcut)
    {
        if let Some(fam) = normalize_shortcut_family(it) {
            fam_map.entry(fam).or_default().push(it);
        }
    }
    for (fam, mut group) in fam_map {
        if group.len() <= 1 {
            continue;
        }
        group.sort_by(|a, b| {
            b.modified_secs
                .cmp(&a.modified_secs)
                .then_with(|| a.full_path.to_ascii_lowercase().cmp(&b.full_path.to_ascii_lowercase()))
        });
        let keeper = group[0];
        let total = group.len();
        for dup in &group[1..] {
            let target_disp = dup
                .shortcut_target
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&dup.name);
            let src_label = if dup.source == "public" {
                "公共桌面"
            } else {
                "用户桌面"
            };
            summary.findings.push(make_finding(
                dup,
                CleanupSeverity::Recommended,
                "duplicate_shortcut",
                format!("重复快捷方式（{fam} 共 {total} 个）"),
                format!("指向 {target_disp}（位于{src_label}）。"),
                format!("桌面上已有更新的同类入口「{}」，留 1 个即可省出格子。", keeper.name),
                "清理重复快捷方式不影响程序本体。".to_string(),
                dup.size_bytes,
                CleanupSafeAction::Recycle,
            ));
        }
    }

    // Engine 4: redundant_archive (Recommended, Recycle)
    for it in active
        .iter()
        .copied()
        .filter(|i| i.kind == "file" && is_archive_ext(&i.extension))
    {
        let base_name = strip_archive_base_name(&it.name);
        let matched = dir_names.iter().find(|d| {
            let d = d.as_str();
            d == base_name
                || base_name.starts_with(&format!("{d}-"))
                || base_name.starts_with(&format!("{d}_"))
                || (base_name.contains("-portable") && base_name.replace("-portable", "") == d)
        });
        if let Some(matched_dir) = matched {
            let sz_str = format_bytes(it.size_bytes);
            summary.findings.push(make_finding(
                it,
                CleanupSeverity::Recommended,
                "redundant_archive",
                format!("已解压的冗余压缩包（释放 {sz_str}）"),
                format!("桌面压缩包（{sz_str}），对应目录「{matched_dir}/」已存在。"),
                "解压后原压缩包通常不再需要留在桌面，长期堆积占空间又占格子。".to_string(),
                "移入回收站不会影响已解压的文件夹。".to_string(),
                it.size_bytes,
                CleanupSafeAction::Recycle,
            ));
        }
    }

    // Track already-flagged desktop item IDs to avoid duplicate cards from overlapping rules.
    let mut flagged_ids: HashSet<String> =
        summary.findings.iter().map(|f| f.item_id.clone()).collect();

    // Engine 5: temp_clutter (Recommended / Review)
    for it in active
        .iter()
        .copied()
        .filter(|i| !i.is_empty && !i.is_broken_shortcut)
    {
        if flagged_ids.contains(&it.id) {
            continue;
        }
        let ln = it.name.to_ascii_lowercase();
        let sz_str = format_bytes(it.size_bytes);

        // 5a. Incomplete downloads & temporary remnants (.tmp/.crdownload/.part/.download)
        if it.kind == "file"
            && matches!(
                it.extension.as_str(),
                ".tmp" | ".crdownload" | ".part" | ".download"
            )
        {
            summary.findings.push(make_finding(
                it,
                CleanupSeverity::Recommended,
                "temp_clutter",
                format!("未完成下载/临时残片（{sz_str}）"),
                format!("临时或中断下载残片（{}）。", it.extension),
                "下载中断或软件异常退出残留的临时文件，通常无法直接使用。".to_string(),
                "安全移入回收站，不影响已完成文件。".to_string(),
                it.size_bytes,
                CleanupSafeAction::Recycle,
            ));
            flagged_ids.insert(it.id.clone());
            continue;
        }

        // 5b. Backup & log files (.bak/.old/.log)
        if it.kind == "file" && matches!(it.extension.as_str(), ".bak" | ".old" | ".log") {
            summary.findings.push(make_finding(
                it,
                CleanupSeverity::Review,
                "temp_clutter",
                format!("临时备份/日志文件（{sz_str}）"),
                format!("桌面备份或运行日志（{}，距修改 {} 天）。", it.extension, it.days_since_modified),
                "软件调试或版本备份产生的过程文件，长期留在桌面易造成杂乱。".to_string(),
                "确认不再需要排查后可安全移入回收站。".to_string(),
                it.size_bytes,
                CleanupSafeAction::Recycle,
            ));
            flagged_ids.insert(it.id.clone());
            continue;
        }

        if it.extension == ".har" {
            summary.findings.push(make_finding(
                it,
                CleanupSeverity::Review,
                "temp_clutter",
                format!("浏览器接口抓包文件（{sz_str}）"),
                "HTTP 网络抓包日志（.har）。".to_string(),
                "一般仅用于一次性接口调试，体积偏大且可能含 Cookie。".to_string(),
                "排查完成后建议移入回收站。".to_string(),
                it.size_bytes,
                CleanupSafeAction::Recycle,
            ));
            flagged_ids.insert(it.id.clone());
            continue;
        }

        if ln.starts_with(".temp") || ln.contains("_upscayl_") || ln == "临时文件" {
            let what = if it.kind == "directory" {
                format!("临时目录「{}」，内含 {} 个文件。", it.name, it.file_count)
            } else {
                format!("带 .temp 或 Upscayl 超分后缀的临时图（{sz_str}）。")
            };
            summary.findings.push(make_finding(
                it,
                CleanupSeverity::Review,
                "temp_clutter",
                format!("临时/超分过程图像（{sz_str}）"),
                what,
                "属于修图或 AI 生图过程生成的临时产物，单张常占数十 MB。".to_string(),
                "建议点「定位查看」确认已用完后再送回收站。".to_string(),
                it.size_bytes,
                CleanupSafeAction::Recycle,
            ));
            flagged_ids.insert(it.id.clone());
            continue;
        }

        if it.extension == ".exe" && is_duplicate_download_exe(&it.name) {
            summary.findings.push(make_finding(
                it,
                CleanupSeverity::Review,
                "temp_clutter",
                format!("重复下载的程序副本（{sz_str}）"),
                format!("带重复编号 ({}) 的 .exe 文件。", it.name),
                "浏览器多次下载留下的重复副本。".to_string(),
                "确认已有副本后可安全清理。".to_string(),
                it.size_bytes,
                CleanupSafeAction::Recycle,
            ));
            flagged_ids.insert(it.id.clone());
            continue;
        }

        // 5c. Stale standalone installers (.msi or setup/installer/安装包 .exe untouched > 14 days)
        if it.kind == "file"
            && it.days_since_modified > 14
            && (it.extension == ".msi"
                || (it.extension == ".exe" && is_installer_exe_name(&ln)))
        {
            summary.findings.push(make_finding(
                it,
                CleanupSeverity::Review,
                "temp_clutter",
                format!("长期未动安装包（{sz_str} · {} 天前）", it.days_since_modified),
                format!("独立安装包「{}」（{}）。", it.name, it.extension),
                "软件安装完成后安装包通常不再需要留在桌面，占空间且容易误点重装。".to_string(),
                "移入回收站不会影响已安装的软件本体。".to_string(),
                it.size_bytes,
                CleanupSafeAction::Recycle,
            ));
            flagged_ids.insert(it.id.clone());
            continue;
        }

        if is_new_folder_name(&it.name)
            || is_new_text_document_name(&it.name)
            || is_repeated_digit_name(&it.name)
        {
            let preview = if !it.top_children.is_empty() {
                let sample: Vec<&str> = it.top_children.iter().take(3).map(String::as_str).collect();
                format!("内含：{}", sample.join("、"))
            } else {
                format!("距上次修改 {} 天", it.days_since_modified)
            };
            let kind_label = if it.kind == "directory" {
                "文件夹"
            } else {
                "文件"
            };
            summary.findings.push(make_finding(
                it,
                CleanupSeverity::Review,
                "temp_clutter",
                "未命名/随意命名的杂乱项".to_string(),
                format!("{kind_label}「{}」（{preview}）。", it.name),
                "命名缺乏语义，极易成为遗忘杂物。".to_string(),
                "请先查看内容确认无用后再清理。".to_string(),
                it.size_bytes,
                CleanupSafeAction::Inspect,
            ));
            flagged_ids.insert(it.id.clone());
            continue;
        }

        // 5d. Double parenthesized numbering "(1)(2)" or duplicate-numbered folder/archive/file
        let stem = item_stem_without_ext(&it.name, &it.extension);
        if has_double_parenthesized_number(stem) {
            summary.findings.push(make_finding(
                it,
                CleanupSeverity::Review,
                "temp_clutter",
                format!("双重编号重复副本（{sz_str}）"),
                format!("名称含多重副本编号「{}」。", it.name),
                "多次重复下载或复制产生的冗余副本，极易混淆最新版本。".to_string(),
                "确认保留主副本后可安全移入回收站。".to_string(),
                it.size_bytes,
                CleanupSafeAction::Recycle,
            ));
            flagged_ids.insert(it.id.clone());
            continue;
        }

        if let Some(base_stem) = strip_trailing_copy_number(stem) {
            let base_lower = base_stem.to_ascii_lowercase();
            let base_full = if it.is_dir || it.extension.is_empty() {
                base_lower.clone()
            } else {
                format!("{base_lower}{}", it.extension)
            };
            let has_sibling = all_names_lower.contains(&base_full)
                || (it.is_dir && dir_names.contains(&base_lower))
                || (is_archive_ext(&it.extension) && dir_names.contains(&base_lower));
            if has_sibling {
                let kind_label = if it.is_dir {
                    "目录"
                } else if is_archive_ext(&it.extension) {
                    "压缩包"
                } else {
                    "文件"
                };
                summary.findings.push(make_finding(
                    it,
                    CleanupSeverity::Review,
                    "temp_clutter",
                    format!("重复编号{kind_label}副本（{sz_str}）"),
                    format!("桌面上已存在同名原项「{base_full}」。"),
                    "重复解压、复制或下载产生的编号副本，占用空间与桌面格子。".to_string(),
                    "建议核对后移入回收站，不影响原项。".to_string(),
                    it.size_bytes,
                    CleanupSafeAction::Recycle,
                ));
                flagged_ids.insert(it.id.clone());
                continue;
            }
        }

        // 5e. Old desktop screenshots (> 30 days)
        if it.kind == "file"
            && it.days_since_modified > 30
            && is_screenshot_image_ext(&it.extension)
            && is_screenshot_file_name(&ln)
        {
            summary.findings.push(make_finding(
                it,
                CleanupSeverity::Review,
                "temp_clutter",
                format!("超过 30 天的桌面旧截图（{sz_str}）"),
                format!("{} 天前保存在桌面的截图「{}」。", it.days_since_modified, it.name),
                "临时截图往往沟通完即失效，长期堆积拖慢桌面整洁度。".to_string(),
                "移入回收站可随时恢复，建议定期清理或归档。".to_string(),
                it.size_bytes,
                CleanupSafeAction::Recycle,
            ));
            flagged_ids.insert(it.id.clone());
        }
    }

    // Engine 6: sensitive_secret (Security, SecureMove, reclaim = 0)
    // Engine 7: large_cold (Optimize, Archive, >= 80 MiB and not already in findings)
    let mut existing_ids: HashSet<String> =
        summary.findings.iter().map(|f| f.item_id.clone()).collect();

    for it in active {
        if it.kind == "file"
            && matches!(it.extension.as_str(), ".txt" | ".env" | ".key")
            && it.size_bytes > 0
            && contains_sensitive_secret_keyword(&it.name)
        {
            let sz_str = format_bytes(it.size_bytes);
            summary.findings.push(make_finding(
                it,
                CleanupSeverity::Security,
                "sensitive_secret",
                "疑似明文密钥/敏感凭证暴露在桌面".to_string(),
                format!("含密钥关键词的明文文件「{}」（{sz_str}）。", it.name),
                "API Key 放桌面存在录屏/远程协助泄露风险，建议转存密码库。".to_string(),
                "请勿直接误删！请先安全备份再移出桌面。".to_string(),
                0,
                CleanupSafeAction::SecureMove,
            ));
            existing_ids.insert(it.id.clone());
        }

        if !existing_ids.contains(&it.id) && it.size_bytes >= LARGE_COLD_THRESHOLD_BYTES {
            let sz_str = format_bytes(it.size_bytes);
            let approx_plus = if it.size_approx { "+" } else { "" };
            let kind_label = if it.kind == "directory" { "目录" } else { "文件" };
            summary.findings.push(make_finding(
                it,
                CleanupSeverity::Optimize,
                "large_cold",
                format!("桌面大体积占用（{sz_str}{approx_plus}）"),
                format!("{kind_label}「{}」，距上次修改 {} 天。", it.name, it.days_since_modified),
                "大体积素材库放在桌面会拖慢扫描与备份，建议按需迁移至数据盘。".to_string(),
                "建议先定位查看后再决定迁移或清理。".to_string(),
                it.size_bytes,
                CleanupSafeAction::Archive,
            ));
            existing_ids.insert(it.id.clone());
        }
    }

    // Engine 8: Curated 13-category system junk + Windows Recycle Bin fusion
    let mut sys_junk_bytes: u64 = 0;
    for cat in system_junk {
        if cat.is_orphan_app || cat.size_bytes == 0 {
            continue;
        }
        let virtual_path = format!("{SYSTEM_JUNK_PATH_PREFIX}{}", cat.id);
        let norm_virtual = normalize_path_key(&virtual_path);
        if protected_paths.contains(&norm_virtual)
            || protected_paths.contains(&cat.id.to_ascii_lowercase())
        {
            continue;
        }

        let severity = if cat.is_recycle_bin {
            CleanupSeverity::Review
        } else if cat.default_selected {
            CleanupSeverity::Recommended
        } else {
            CleanupSeverity::Review
        };

        let engine = if cat.is_recycle_bin {
            "recycle_bin"
        } else {
            "system_junk"
        };

        let sz_str = format_bytes(cat.size_bytes);
        let trunc_suffix = if cat.truncated { "+" } else { "" };
        let title = if cat.is_recycle_bin {
            format!("回收站已堆积 {sz_str}（{} 项）", cat.file_count)
        } else {
            format!("系统可清缓存（{sz_str}{trunc_suffix} · {} 个文件）", cat.file_count)
        };
        let reveal_path = if cat.is_recycle_bin {
            "shell:RecycleBinFolder".to_string()
        } else {
            cat.open_dir.clone()
        };
        let what_is_it = if !cat.open_dir.is_empty() {
            format!("{}（位于 {}）", cat.description, cat.open_dir)
        } else {
            cat.description.clone()
        };
        let why_cleanable = if cat.is_recycle_bin {
            "已删除文件仍在回收站占用磁盘空间，确认无误后可一键清空释放。".to_string()
        } else {
            "系统与应用运行自动生成的缓存残片，清理后可安全重建并释放磁盘空间。".to_string()
        };
        let impact = if cat.is_recycle_bin {
            "永久清空回收站内所有文件（清空后不可直接还原，请先确认）。".to_string()
        } else if cat.requires_admin {
            "仅清理缓存文件，绝不触碰个人数据；部分系统目录可能需要管理员权限。".to_string()
        } else {
            "仅清理缓存文件，绝不触碰个人文档、书签、密码或聊天记录。".to_string()
        };

        sys_junk_bytes = sys_junk_bytes.saturating_add(cat.size_bytes);
        summary.findings.push(CleanupFinding {
            id: format!("{engine}:{}", cat.id),
            engine: engine.to_string(),
            severity,
            safe_action: CleanupSafeAction::Recycle,
            item_id: format!("sysjunk:{}", cat.id),
            item_name: cat.name.clone(),
            full_path: virtual_path,
            reveal_path,
            title,
            what_is_it,
            why_cleanable,
            impact,
            reclaim_bytes: cat.size_bytes,
        });
    }

    // Exact sort: severity rank asc, then reclaim_bytes desc
    summary.findings.sort_by(|a, b| {
        a.severity
            .rank()
            .cmp(&b.severity.rank())
            .then_with(|| b.reclaim_bytes.cmp(&a.reclaim_bytes))
            .then_with(|| a.item_name.to_ascii_lowercase().cmp(&b.item_name.to_ascii_lowercase()))
    });

    // Counts & deduped total_reclaim_bytes (Critical | Recommended | Review ONLY) + optimize_total_bytes
    let mut seen_reclaim: HashSet<String> = HashSet::new();
    let mut seen_optimize: HashSet<String> = HashSet::new();
    for f in &summary.findings {
        summary.counts[f.severity.rank()] += 1;
        if matches!(
            f.severity,
            CleanupSeverity::Critical | CleanupSeverity::Recommended | CleanupSeverity::Review
        ) && seen_reclaim.insert(f.item_id.clone())
        {
            summary.total_reclaim_bytes =
                summary.total_reclaim_bytes.saturating_add(f.reclaim_bytes);
        } else if f.severity == CleanupSeverity::Optimize && seen_optimize.insert(f.item_id.clone())
        {
            summary.optimize_total_bytes =
                summary.optimize_total_bytes.saturating_add(f.reclaim_bytes);
        }
    }

    let crit = summary.counts[CleanupSeverity::Critical.rank()] as f64;
    let sec = summary.counts[CleanupSeverity::Security.rank()] as f64;
    let rec = summary.counts[CleanupSeverity::Recommended.rank()] as f64;
    let rev = summary.counts[CleanupSeverity::Review.rank()] as f64;
    let excess = items.len().saturating_sub(45) as f64;
    let sys_junk_mb = (sys_junk_bytes as f64) / (1024.0 * 1024.0);
    let sys_size_penalty = (sys_junk_mb / 200.0).min(10.0) * 2.5;
    let penalty = crit * 5.0 + rec * 3.5 + rev * 1.8 + sec * 5.0 + excess * 0.25 + sys_size_penalty;
    summary.health_score = (100.0 - penalty).round().clamp(25.0, 100.0) as u32;

    summary
}

#[allow(clippy::too_many_arguments)]
fn make_finding(
    item: &CleanupDesktopItem,
    severity: CleanupSeverity,
    engine: &str,
    title: String,
    what_is_it: String,
    why_cleanable: String,
    impact: String,
    reclaim_bytes: u64,
    safe_action: CleanupSafeAction,
) -> CleanupFinding {
    CleanupFinding {
        id: format!("{engine}:{}", item.id),
        engine: engine.to_string(),
        severity,
        safe_action,
        item_id: item.id.clone(),
        item_name: item.name.clone(),
        full_path: item.full_path.clone(),
        reveal_path: item.full_path.clone(),
        title,
        what_is_it,
        why_cleanable,
        impact,
        reclaim_bytes,
    }
}

/// Normalizes a shortcut into its application family key for duplicate detection.
pub fn normalize_shortcut_family(item: &CleanupDesktopItem) -> Option<String> {
    let target = item.shortcut_target.as_deref().unwrap_or("");
    let lower = format!("{} {target}", item.display_name).to_ascii_lowercase();
    if lower.contains("ziniao") || lower.contains("紫鸟") {
        return Some("紫鸟浏览器 (Ziniao)".to_string());
    }
    if lower.contains("v2rayn") {
        return Some("v2rayN".to_string());
    }
    if lower.contains("anydesk") {
        return Some("AnyDesk".to_string());
    }
    if lower.contains("wechat") || lower.contains("weixin") || lower.contains("微信") {
        return Some("微信".to_string());
    }
    if lower.contains("chrome.exe") {
        return Some("Google Chrome".to_string());
    }
    if lower.contains("photoshop.exe") {
        return Some("Adobe Photoshop".to_string());
    }

    let trimmed_target = target.trim();
    if !trimmed_target.is_empty() {
        let base = Path::new(trimmed_target)
            .file_name()
            .map(|s| s.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        if matches!(
            base.as_str(),
            "launcher.exe" | "start.exe" | "app.exe" | "main.exe" | "client.exe" | "run.exe"
        ) {
            return Some(trimmed_target.to_ascii_lowercase());
        }
        if !base.is_empty() {
            return Some(base);
        }
    }
    None
}

fn strip_archive_base_name(name: &str) -> String {
    const SUFFIXES: &[&str] = &[".tar.gz", ".zip", ".rar", ".7z", ".tgz", ".tar", ".gz"];
    for suffix in SUFFIXES {
        if let Some(stem) = strip_suffix_ignore_ascii_case(name, suffix) {
            return stem.to_ascii_lowercase();
        }
    }
    name.to_ascii_lowercase()
}

fn is_duplicate_download_exe(name: &str) -> bool {
    let Some(stem) = strip_suffix_ignore_ascii_case(name.trim(), ".exe") else {
        return false;
    };
    ends_with_parenthesized_digits(stem)
}

fn ends_with_parenthesized_digits(s: &str) -> bool {
    let Some(without_close) = s.strip_suffix(')') else {
        return false;
    };
    let Some(open_idx) = without_close.rfind('(') else {
        return false;
    };
    let digits = &without_close[open_idx + 1..];
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

fn is_new_folder_name(name: &str) -> bool {
    let trimmed = name.trim();
    let Some(rest) = trimmed.strip_prefix("新建文件夹") else {
        return false;
    };
    let rest = rest.trim_start();
    rest.is_empty() || is_parenthesized_digits(rest)
}

fn is_repeated_digit_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.len() >= 5
        && bytes[0].is_ascii_digit()
        && bytes.iter().all(|&b| b == bytes[0])
}

fn is_installer_exe_name(name_lower: &str) -> bool {
    name_lower.contains("setup")
        || name_lower.contains("installer")
        || name_lower.contains("安装包")
}

fn item_stem_without_ext<'a>(name: &'a str, ext: &str) -> &'a str {
    let trimmed = name.trim();
    if ext.is_empty() {
        return trimmed;
    }
    strip_suffix_ignore_ascii_case(trimmed, ext).unwrap_or(trimmed)
}

fn strip_trailing_copy_number(stem: &str) -> Option<&str> {
    let trimmed = stem.trim_end();
    let without_close = trimmed.strip_suffix(')')?;
    let open_idx = without_close.rfind('(')?;
    let digits = &without_close[open_idx + 1..];
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let base = without_close[..open_idx].trim_end();
    if base.is_empty() {
        None
    } else {
        Some(base)
    }
}

fn has_double_parenthesized_number(stem: &str) -> bool {
    let Some(first_base) = strip_trailing_copy_number(stem) else {
        return false;
    };
    strip_trailing_copy_number(first_base).is_some()
}

fn is_screenshot_image_ext(ext_lower: &str) -> bool {
    matches!(
        ext_lower,
        ".png" | ".jpg" | ".jpeg" | ".webp" | ".bmp"
    )
}

fn is_screenshot_file_name(name_lower: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "screenshot",
        "screen shot",
        "微信图片",
        "snipaste",
        "qq截图",
        "屏幕截图",
        "截屏",
        "capture_",
        "wx_camera_",
    ];
    PREFIXES.iter().any(|kw| name_lower.contains(kw))
}

fn contains_sensitive_secret_keyword(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    const KEYWORDS: &[&str] = &[
        "api-key",
        "api_key",
        "apikey",
        "deepseek-key",
        "deepseek_key",
        "deepseekkey",
        "secret",
        "token",
        "password",
        "密码",
    ];
    KEYWORDS.iter().any(|kw| lower.contains(kw))
}

// ============================================================================
// Fast 13-Category Curated System Junk + Recycle Bin Scanner (for Cleanup Radar)
// ============================================================================

struct RadarJunkRule {
    id: &'static str,
    group: JunkGroup,
    name: &'static str,
    description: &'static str,
    risk_badge: &'static str,
    requires_admin: bool,
    default_selected: bool,
    paths: Vec<String>,
    file_patterns: Vec<String>,
    is_recycle_bin: bool,
}

fn env_dir_clean(var: &str) -> Option<PathBuf> {
    let raw = std::env::var(var).ok()?;
    let trimmed = raw.trim().replace('/', "\\");
    let clean = trimmed.trim_end_matches('\\');
    if clean.is_empty() {
        None
    } else {
        Some(PathBuf::from(clean))
    }
}

fn is_existing_real_dir_fast(path: &Path) -> bool {
    let wide: Vec<u16> = OsStr::new(path.as_os_str())
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let attrs = unsafe { GetFileAttributesW(PCWSTR(wide.as_ptr())) };
    attrs != INVALID_FILE_ATTRIBUTES
        && (attrs & FILE_ATTRIBUTE_DIRECTORY.0) != 0
        && (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) == 0
}

fn push_unique_dir_str(out: &mut Vec<String>, seen: &mut HashSet<String>, path: PathBuf) {
    let norm = path
        .to_string_lossy()
        .trim()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_string();
    if norm.is_empty() {
        return;
    }
    if seen.insert(norm.to_ascii_lowercase()) {
        out.push(norm);
    }
}

fn reg_query_hkcu_str(subkey: &str, value_name: &str) -> Option<String> {
    let w_sub: Vec<u16> = OsStr::new(subkey)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut hkey = HKEY::default();
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(w_sub.as_ptr()), Some(0), KEY_QUERY_VALUE, &mut hkey) }
        != ERROR_SUCCESS
    {
        return None;
    }
    struct KeyGuard(HKEY);
    impl Drop for KeyGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = RegCloseKey(self.0);
                }
            }
        }
    }
    let guard = KeyGuard(hkey);

    let w_val: Vec<u16> = OsStr::new(value_name)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut val_type = REG_VALUE_TYPE::default();
    let mut byte_len = 0u32;
    if unsafe {
        RegQueryValueExW(
            guard.0,
            PCWSTR(w_val.as_ptr()),
            None,
            Some(&mut val_type),
            None,
            Some(&mut byte_len),
        )
    } != ERROR_SUCCESS
        || byte_len == 0
        || (val_type != REG_SZ && val_type != REG_EXPAND_SZ)
    {
        return None;
    }
    let mut buf = vec![0u16; (byte_len as usize).div_ceil(2)];
    let mut actual = (buf.len() * 2) as u32;
    if unsafe {
        RegQueryValueExW(
            guard.0,
            PCWSTR(w_val.as_ptr()),
            None,
            Some(&mut val_type),
            Some(buf.as_mut_ptr().cast()),
            Some(&mut actual),
        )
    } != ERROR_SUCCESS
    {
        return None;
    }
    let valid = (actual as usize / 2).min(buf.len());
    let nul = buf[..valid].iter().position(|&c| c == 0).unwrap_or(valid);
    Some(OsString::from_wide(&buf[..nul]).to_string_lossy().into_owned())
}

fn radar_documents_dir() -> Option<PathBuf> {
    if let Some(raw) = reg_query_hkcu_str(
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders",
        "Personal",
    ) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && !trimmed.contains('%') {
            return Some(PathBuf::from(trimmed));
        }
    }
    env_dir_clean("USERPROFILE").map(|u| u.join("Documents"))
}

fn build_radar_builtin_junk_rules() -> Vec<RadarJunkRule> {
    let windir = env_dir_clean("WINDIR").unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let sys_drive = std::env::var("SystemDrive")
        .ok()
        .map(|s| s.trim().trim_end_matches('\\').to_ascii_uppercase())
        .filter(|s| s.len() == 2 && s.as_bytes()[1] == b':')
        .map(|s| PathBuf::from(format!("{s}\\")))
        .unwrap_or_else(|| PathBuf::from(r"C:\"));
    let local = env_dir_clean("LOCALAPPDATA");
    let local_low = local
        .as_ref()
        .and_then(|l| l.parent().map(|p| p.join("LocalLow")))
        .or_else(|| env_dir_clean("USERPROFILE").map(|u| u.join(r"AppData\LocalLow")));
    let appdata = env_dir_clean("APPDATA");
    let prog_data = env_dir_clean("ProgramData");

    // 1. user_temp
    let mut user_temp_paths = Vec::new();
    let mut seen = HashSet::new();
    if let Some(t) = env_dir_clean("TEMP") {
        push_unique_dir_str(&mut user_temp_paths, &mut seen, t);
    }
    if let Some(t) = env_dir_clean("TMP") {
        push_unique_dir_str(&mut user_temp_paths, &mut seen, t);
    }

    // 2. win_temp
    let win_temp_paths = vec![windir.join("Temp").to_string_lossy().into_owned()];

    // 3. windows_update_cache
    let mut wu_paths = Vec::new();
    let mut seen_wu = HashSet::new();
    push_unique_dir_str(&mut wu_paths, &mut seen_wu, windir.join(r"SoftwareDistribution\Download"));
    push_unique_dir_str(
        &mut wu_paths,
        &mut seen_wu,
        windir.join(r"ServiceProfiles\NetworkService\AppData\Local\Microsoft\Windows\DeliveryOptimization\Cache"),
    );
    if let Some(ref pd) = prog_data {
        push_unique_dir_str(
            &mut wu_paths,
            &mut seen_wu,
            pd.join(r"Microsoft\Windows\DeliveryOptimization\Cache"),
        );
    }

    // 4. wer_and_dumps
    let mut wer_paths = Vec::new();
    let mut seen_wer = HashSet::new();
    if let Some(ref l) = local {
        push_unique_dir_str(&mut wer_paths, &mut seen_wer, l.join("CrashDumps"));
        push_unique_dir_str(&mut wer_paths, &mut seen_wer, l.join(r"Microsoft\Windows\WER\ReportArchive"));
        push_unique_dir_str(&mut wer_paths, &mut seen_wer, l.join(r"Microsoft\Windows\WER\ReportQueue"));
    }
    if let Some(ref pd) = prog_data {
        push_unique_dir_str(&mut wer_paths, &mut seen_wer, pd.join(r"Microsoft\Windows\WER\ReportArchive"));
        push_unique_dir_str(&mut wer_paths, &mut seen_wer, pd.join(r"Microsoft\Windows\WER\ReportQueue"));
    }
    push_unique_dir_str(&mut wer_paths, &mut seen_wer, windir.join("Minidump"));

    // 5. explorer_thumb_cache
    let thumb_paths = local
        .as_ref()
        .map(|l| vec![l.join(r"Microsoft\Windows\Explorer").to_string_lossy().into_owned()])
        .unwrap_or_default();

    // 6. windows_inet_logs
    let mut inet_log_paths = Vec::new();
    let mut seen_il = HashSet::new();
    push_unique_dir_str(&mut inet_log_paths, &mut seen_il, windir.join(r"Logs\CBS"));
    push_unique_dir_str(&mut inet_log_paths, &mut seen_il, windir.join(r"Logs\DISM"));
    if let Some(ref l) = local {
        push_unique_dir_str(&mut inet_log_paths, &mut seen_il, l.join(r"Microsoft\Windows\INetCache"));
    }

    // 7. gpu_shader_cache
    let mut gpu_shader_paths = Vec::new();
    let mut seen_gs = HashSet::new();
    if let Some(ref l) = local {
        for rel in [
            "D3DSCache",
            r"NVIDIA\DXCache",
            r"NVIDIA\GLCache",
            r"AMD\DxCache",
            r"AMD\GLCache",
            r"AMD\VkCache",
            r"Intel\ShaderCache",
        ] {
            push_unique_dir_str(&mut gpu_shader_paths, &mut seen_gs, l.join(rel));
        }
    }
    if let Some(ref ll) = local_low {
        for rel in [
            r"NVIDIA\PerDriverVersion\DXCache",
            r"NVIDIA\PerDriverVersion\GLCache",
            r"Intel\ShaderCache",
        ] {
            push_unique_dir_str(&mut gpu_shader_paths, &mut seen_gs, ll.join(rel));
        }
    }
    if let Some(ref pd) = prog_data {
        push_unique_dir_str(&mut gpu_shader_paths, &mut seen_gs, pd.join(r"NVIDIA Corporation\NV_Cache"));
    }

    // 8. gpu_installer_cache
    let mut gpu_inst_paths = Vec::new();
    let mut seen_gi = HashSet::new();
    if let Some(ref pd) = prog_data {
        push_unique_dir_str(&mut gpu_inst_paths, &mut seen_gi, pd.join(r"NVIDIA Corporation\Downloader"));
    }
    push_unique_dir_str(&mut gpu_inst_paths, &mut seen_gi, sys_drive.join(r"NVIDIA\DisplayDriver"));
    push_unique_dir_str(&mut gpu_inst_paths, &mut seen_gi, sys_drive.join(r"AMD\Chipset_Software"));

    // 9. browser_cache (strictly cache-only subdirs)
    let mut browser_paths = Vec::new();
    let mut seen_br = HashSet::new();
    if let Some(ref l) = local {
        for root in [
            l.join(r"Google\Chrome\User Data"),
            l.join(r"Microsoft\Edge\User Data"),
            l.join(r"BraveSoftware\Brave-Browser\User Data"),
        ] {
            if !is_existing_real_dir_fast(&root) {
                continue;
            }
            if let Ok(rd) = fs::read_dir(&root) {
                for entry in rd.flatten() {
                    let p = entry.path();
                    if !is_existing_real_dir_fast(&p) {
                        continue;
                    }
                    let nm = entry.file_name().to_string_lossy().to_ascii_lowercase();
                    if nm == "default" || nm.starts_with("profile ") {
                        for sub in [
                            r"Cache\Cache_Data",
                            "Code Cache",
                            "GPUCache",
                            r"Service Worker\CacheStorage",
                        ] {
                            let target = p.join(sub);
                            if is_existing_real_dir_fast(&target) {
                                push_unique_dir_str(&mut browser_paths, &mut seen_br, target);
                            }
                        }
                    }
                }
            }
        }
        let ff_profiles = l.join(r"Mozilla\Firefox\Profiles");
        if is_existing_real_dir_fast(&ff_profiles)
            && let Ok(rd) = fs::read_dir(&ff_profiles)
        {
            for entry in rd.flatten() {
                let cache2 = entry.path().join("cache2");
                if is_existing_real_dir_fast(&cache2) {
                    push_unique_dir_str(&mut browser_paths, &mut seen_br, cache2);
                }
            }
        }
    }

    // 10. im_media_cache (strictly temp/cache subdirs, NEVER WeChat Msg/File/Image)
    let mut im_paths = Vec::new();
    let mut seen_im = HashSet::new();
    if let Some(ref a) = appdata {
        for rel in [
            r"Tencent\QQ\Temp",
            r"DingTalk\Cache",
            r"DingTalk\Code Cache",
            r"DingTalk\GPUCache",
            r"LarkShell\Cache",
            r"LarkShell\Code Cache",
            r"LarkShell\GPUCache",
            r"discord\Cache",
            r"discord\Cache\Cache_Data",
            r"discord\Code Cache",
            r"discord\GPUCache",
        ] {
            let p = a.join(rel);
            if is_existing_real_dir_fast(&p) {
                push_unique_dir_str(&mut im_paths, &mut seen_im, p);
            }
        }
    }
    if let Some(ref l) = local {
        for rel in [
            r"Tencent\QQ\Temp",
            r"DingTalk\Cache",
            r"DingTalk\Code Cache",
            r"DingTalk\GPUCache",
            r"LarkShell\Cache",
            r"LarkShell\Code Cache",
            r"LarkShell\GPUCache",
        ] {
            let p = l.join(rel);
            if is_existing_real_dir_fast(&p) {
                push_unique_dir_str(&mut im_paths, &mut seen_im, p);
            }
        }
    }
    if let Some(docs) = radar_documents_dir() {
        let qq_temp = docs.join(r"Tencent Files\All Users\QQ\Temp");
        if is_existing_real_dir_fast(&qq_temp) {
            push_unique_dir_str(&mut im_paths, &mut seen_im, qq_temp);
        }
        let wechat_root = reg_query_hkcu_str(r"Software\Tencent\WeChat", "FileSavePath")
            .and_then(|raw| {
                let t = raw.trim();
                if t.is_empty() || t.eq_ignore_ascii_case("MyDocument:") || t.contains('%') {
                    None
                } else {
                    let base = PathBuf::from(t);
                    let nested = base.join("WeChat Files");
                    if nested.is_dir() {
                        Some(nested)
                    } else if base.is_dir() {
                        Some(base)
                    } else {
                        None
                    }
                }
            })
            .unwrap_or_else(|| docs.join("WeChat Files"));
        if is_existing_real_dir_fast(&wechat_root) {
            let cef = wechat_root.join(r"All Users\CefResources");
            if is_existing_real_dir_fast(&cef) {
                push_unique_dir_str(&mut im_paths, &mut seen_im, cef);
            }
            if let Ok(rd) = fs::read_dir(&wechat_root) {
                for entry in rd.flatten() {
                    let acct = entry.path();
                    if !is_existing_real_dir_fast(&acct) {
                        continue;
                    }
                    let nm = entry.file_name().to_string_lossy().to_ascii_lowercase();
                    if matches!(nm.as_str(), "all users" | "applet" | "wmpf") {
                        continue;
                    }
                    for rel in [
                        r"FileStorage\Cache",
                        r"FileStorage\Sns\Cache",
                        r"FileStorage\General\Data\Cache",
                    ] {
                        let target = acct.join(rel);
                        if is_existing_real_dir_fast(&target) {
                            push_unique_dir_str(&mut im_paths, &mut seen_im, target);
                        }
                    }
                }
            }
        }
    }

    // 11. game_launcher_cache
    let mut game_paths = Vec::new();
    let mut seen_gm = HashSet::new();
    if let Some(ref l) = local {
        for rel in [
            r"Steam\htmlcache\Cache",
            r"Steam\htmlcache\Code Cache",
            r"Steam\htmlcache\GPUCache",
            r"EpicGamesLauncher\Saved\Logs",
            r"Battle.net\Cache",
            r"Battle.net\BrowserCache",
        ] {
            let p = l.join(rel);
            if is_existing_real_dir_fast(&p) {
                push_unique_dir_str(&mut game_paths, &mut seen_gm, p);
            }
        }
    }
    if let Some(ref pd) = prog_data {
        let bnet = pd.join(r"Battle.net\Agent\data\cache");
        if is_existing_real_dir_fast(&bnet) {
            push_unique_dir_str(&mut game_paths, &mut seen_gm, bnet);
        }
    }

    // 12. dev_pkg_cache
    let mut dev_paths = Vec::new();
    let mut seen_dev = HashSet::new();
    if let Some(ref l) = local {
        for rel in [
            "npm-cache",
            r"pip\cache",
            r"uv\cache",
            r"NuGet\v3-cache",
            r"NuGet\plugins-cache",
            r"node-gyp\Cache",
            r"electron\Cache",
            r"electron-builder\Cache",
            r"Yarn\Cache",
        ] {
            push_unique_dir_str(&mut dev_paths, &mut seen_dev, l.join(rel));
        }
    }
    if let Some(ref a) = appdata {
        for rel in [
            "npm-cache",
            r"Code\Cache\Cache_Data",
            r"Code\CachedData",
            r"Code\Code Cache",
            r"Code\GPUCache",
        ] {
            push_unique_dir_str(&mut dev_paths, &mut seen_dev, a.join(rel));
        }
    }

    vec![
        RadarJunkRule {
            id: "user_temp",
            group: JunkGroup::System,
            name: "用户临时文件",
            description: "当前用户临时目录 (%TEMP%) 中的安装残留与程序临时文件",
            risk_badge: "安全推荐",
            requires_admin: false,
            default_selected: true,
            paths: user_temp_paths,
            file_patterns: Vec::new(),
            is_recycle_bin: false,
        },
        RadarJunkRule {
            id: "win_temp",
            group: JunkGroup::System,
            name: "系统临时文件",
            description: "Windows 系统临时目录 (%WINDIR%\\Temp) 维护残片",
            risk_badge: "安全推荐",
            requires_admin: true,
            default_selected: true,
            paths: win_temp_paths,
            file_patterns: Vec::new(),
            is_recycle_bin: false,
        },
        RadarJunkRule {
            id: "windows_update_cache",
            group: JunkGroup::System,
            name: "Windows 更新下载缓存",
            description: "已下载的系统补丁与传递优化缓存，不影响已安装更新",
            risk_badge: "安全推荐",
            requires_admin: true,
            default_selected: true,
            paths: wu_paths,
            file_patterns: Vec::new(),
            is_recycle_bin: false,
        },
        RadarJunkRule {
            id: "wer_and_dumps",
            group: JunkGroup::System,
            name: "崩溃转储与错误报告",
            description: "应用 CrashDumps、系统 Minidump 与 WER 错误报告归档",
            risk_badge: "安全推荐",
            requires_admin: true,
            default_selected: true,
            paths: wer_paths,
            file_patterns: Vec::new(),
            is_recycle_bin: false,
        },
        RadarJunkRule {
            id: "explorer_thumb_cache",
            group: JunkGroup::System,
            name: "资源管理器缩略图缓存",
            description: "thumbcache_*.db 缩略图数据库（浏览目录时系统自动重建）",
            risk_badge: "安全推荐",
            requires_admin: false,
            default_selected: true,
            paths: thumb_paths,
            file_patterns: vec!["thumbcache_*.db".to_string()],
            is_recycle_bin: false,
        },
        RadarJunkRule {
            id: "windows_inet_logs",
            group: JunkGroup::System,
            name: "系统维护日志与网络临时文件",
            description: "CBS/DISM 诊断日志及 WinINet 临时缓存文件",
            risk_badge: "按需清理",
            requires_admin: true,
            default_selected: false,
            paths: inet_log_paths,
            file_patterns: vec![
                "*.log".to_string(),
                "*.cab".to_string(),
                "*.tmp".to_string(),
                "*.dat".to_string(),
                "*.etl".to_string(),
            ],
            is_recycle_bin: false,
        },
        RadarJunkRule {
            id: "gpu_shader_cache",
            group: JunkGroup::Gpu,
            name: "显卡着色器缓存",
            description: "Direct3D 及 NVIDIA/AMD/Intel 驱动着色器缓存",
            risk_badge: "安全推荐",
            requires_admin: false,
            default_selected: true,
            paths: gpu_shader_paths,
            file_patterns: Vec::new(),
            is_recycle_bin: false,
        },
        RadarJunkRule {
            id: "gpu_installer_cache",
            group: JunkGroup::Gpu,
            name: "显卡驱动安装包残留",
            description: "NVIDIA/AMD 驱动安装后残留的下载器与解压目录",
            risk_badge: "按需清理",
            requires_admin: true,
            default_selected: false,
            paths: gpu_inst_paths,
            file_patterns: Vec::new(),
            is_recycle_bin: false,
        },
        RadarJunkRule {
            id: "browser_cache",
            group: JunkGroup::Browser,
            name: "浏览器网页与代码缓存",
            description: "Chrome/Edge/Brave/Firefox 网页缓存（绝不触碰书签/密码/Cookie）",
            risk_badge: "安全推荐",
            requires_admin: false,
            default_selected: true,
            paths: browser_paths,
            file_patterns: Vec::new(),
            is_recycle_bin: false,
        },
        RadarJunkRule {
            id: "im_media_cache",
            group: JunkGroup::App,
            name: "即时通讯临时缓存",
            description: "QQ/微信/钉钉/飞书/Discord 临时缓存（绝不触碰聊天记录与原图）",
            risk_badge: "安全推荐",
            requires_admin: false,
            default_selected: true,
            paths: im_paths,
            file_patterns: Vec::new(),
            is_recycle_bin: false,
        },
        RadarJunkRule {
            id: "game_launcher_cache",
            group: JunkGroup::App,
            name: "游戏平台网页缓存",
            description: "Steam / Epic / 战网内嵌浏览器缓存，不影响已安装游戏",
            risk_badge: "安全推荐",
            requires_admin: false,
            default_selected: true,
            paths: game_paths,
            file_patterns: Vec::new(),
            is_recycle_bin: false,
        },
        RadarJunkRule {
            id: "dev_pkg_cache",
            group: JunkGroup::App,
            name: "开发工具与包管理器缓存",
            description: "npm / pip / uv / NuGet / Yarn / Electron / VS Code 缓存",
            risk_badge: "按需清理",
            requires_admin: false,
            default_selected: false,
            paths: dev_paths,
            file_patterns: Vec::new(),
            is_recycle_bin: false,
        },
        RadarJunkRule {
            id: "recycle_bin",
            group: JunkGroup::Recycle,
            name: "Windows 回收站",
            description: "所有固定磁盘上的 Windows 回收站待清空项目",
            risk_badge: "谨慎确认",
            requires_admin: false,
            default_selected: false,
            paths: Vec::new(),
            file_patterns: Vec::new(),
            is_recycle_bin: true,
        },
    ]
}

fn query_recycle_bin_stats_fast() -> (u64, u64) {
    let mut info = SHQUERYRBINFO {
        cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32,
        ..Default::default()
    };
    if unsafe { SHQueryRecycleBinW(PCWSTR::null(), &mut info) }.is_ok() {
        (info.i64Size.max(0) as u64, info.i64NumItems.max(0) as u64)
    } else {
        (0, 0)
    }
}

fn measure_pattern_dir_bounded(
    root: &Path,
    patterns: &[String],
    cancel: Option<&AtomicBool>,
) -> (u64, u64, bool) {
    if !is_existing_real_dir_fast(root) {
        return (0, 0, false);
    }
    let deadline = Instant::now() + Duration::from_millis(RADAR_JUNK_SCAN_TIMEOUT_MS as u64);
    let mut stack = vec![root.to_path_buf()];
    let mut total_bytes = 0u64;
    let mut matched = 0u64;
    let mut visited = 0u64;
    let mut truncated = false;

    while let Some(dir) = stack.pop() {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) || Instant::now() >= deadline {
            truncated = true;
            break;
        }
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            if visited >= RADAR_JUNK_SCAN_MAX_FILES
                || Instant::now() >= deadline
                || cancel.is_some_and(|c| c.load(Ordering::Relaxed))
            {
                truncated = true;
                return (total_bytes, matched, truncated);
            }
            let p = entry.path();
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                if is_existing_real_dir_fast(&p) {
                    stack.push(p);
                }
            } else if ft.is_file() {
                visited += 1;
                let fname = entry.file_name().to_string_lossy().into_owned();
                if patterns
                    .iter()
                    .any(|pat| startup_junk::matches_wildcard_ci(&fname, pat))
                {
                    matched += 1;
                    if let Ok(meta) = entry.metadata() {
                        total_bytes = total_bytes.saturating_add(meta.len());
                    }
                }
            }
        }
    }

    (total_bytes, matched, truncated)
}

/// Fast bounded scanner for the 13 curated system-junk categories + Windows Recycle Bin
/// fused into Cleanup Radar (milliseconds to ~1s, strictly non-blocking, 0-auto-check).
pub fn scan_radar_system_junk(cancel: Option<&AtomicBool>) -> Vec<JunkCategoryInfo> {
    let rules = build_radar_builtin_junk_rules();
    let mut out = Vec::with_capacity(rules.len());

    for rule in rules {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            break;
        }
        if rule.is_recycle_bin {
            let (size_bytes, file_count) = query_recycle_bin_stats_fast();
            out.push(JunkCategoryInfo {
                id: rule.id.to_string(),
                group: rule.group,
                name: rule.name.to_string(),
                description: rule.description.to_string(),
                risk_badge: rule.risk_badge.to_string(),
                requires_admin: rule.requires_admin,
                default_selected: rule.default_selected,
                selected: false,
                paths: Vec::new(),
                file_patterns: Vec::new(),
                size_bytes,
                file_count,
                truncated: false,
                is_recycle_bin: true,
                is_orphan_app: false,
                open_dir: String::new(),
            });
            continue;
        }

        let mut existing = Vec::new();
        let mut total_bytes = 0u64;
        let mut total_files = 0u64;
        let mut truncated = false;

        for raw in &rule.paths {
            if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                break;
            }
            let p = Path::new(raw);
            if !is_existing_real_dir_fast(p) {
                continue;
            }
            existing.push(raw.clone());
            if rule.file_patterns.is_empty() {
                if let Some(stats) = deskpilot_scan::scan_dir_stats_impl(
                    raw,
                    -1,
                    RADAR_JUNK_SCAN_MAX_FILES,
                    RADAR_JUNK_SCAN_TIMEOUT_MS,
                ) {
                    total_bytes = total_bytes.saturating_add(stats.total_bytes);
                    total_files = total_files.saturating_add(stats.file_count);
                    if stats.truncated != 0 {
                        truncated = true;
                    }
                }
            } else {
                let (b, f, t) = measure_pattern_dir_bounded(p, &rule.file_patterns, cancel);
                total_bytes = total_bytes.saturating_add(b);
                total_files = total_files.saturating_add(f);
                truncated |= t;
            }
        }

        let open_dir = existing.first().cloned().unwrap_or_default();
        out.push(JunkCategoryInfo {
            id: rule.id.to_string(),
            group: rule.group,
            name: rule.name.to_string(),
            description: rule.description.to_string(),
            risk_badge: rule.risk_badge.to_string(),
            requires_admin: rule.requires_admin,
            default_selected: rule.default_selected,
            selected: false,
            paths: existing,
            file_patterns: rule.file_patterns,
            size_bytes: total_bytes,
            file_count: total_files,
            truncated,
            is_recycle_bin: false,
            is_orphan_app: false,
            open_dir,
        });
    }

    out
}

fn build_selected_junk_categories_for_ids(rule_ids: &[String]) -> (Vec<JunkCategoryInfo>, Vec<String>) {
    let rules = build_radar_builtin_junk_rules();
    let mut matched = Vec::new();
    let mut unknown = Vec::new();
    for id in rule_ids {
        if let Some(rule) = rules.iter().find(|r| r.id.eq_ignore_ascii_case(id)) {
            let existing: Vec<String> = if rule.is_recycle_bin {
                Vec::new()
            } else {
                rule.paths
                    .iter()
                    .filter(|p| is_existing_real_dir_fast(Path::new(p)))
                    .cloned()
                    .collect()
            };
            let open_dir = existing.first().cloned().unwrap_or_default();
            matched.push(JunkCategoryInfo {
                id: rule.id.to_string(),
                group: rule.group,
                name: rule.name.to_string(),
                description: rule.description.to_string(),
                risk_badge: rule.risk_badge.to_string(),
                requires_admin: rule.requires_admin,
                default_selected: rule.default_selected,
                selected: true,
                paths: existing,
                file_patterns: rule.file_patterns.clone(),
                size_bytes: 0,
                file_count: 0,
                truncated: false,
                is_recycle_bin: rule.is_recycle_bin,
                is_orphan_app: false,
                open_dir,
            });
        } else {
            unknown.push(id.clone());
        }
    }
    (matched, unknown)
}

/// Safely sends `paths` to the Windows Recycle Bin (`FO_DELETE` + `FOF_ALLOWUNDO |
/// FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI`), attempting a single batch operation first
/// with per-item fallback, verifies disappearance from disk, and records a `"cleanup"` transaction
/// into `transactions.json`.
pub fn recycle_cleanup_paths(paths: &[String]) -> (usize, usize, Vec<String>, TransactionRecord) {
    recycle_cleanup_paths_at(paths, &transactions_path(), true)
}

fn recycle_cleanup_paths_at(
    paths: &[String],
    tx_path: &Path,
    notify_shell: bool,
) -> (usize, usize, Vec<String>, TransactionRecord) {
    let mut rec = TransactionRecord {
        id: new_transaction_id(),
        timestamp: local_timestamp_string(),
        title: String::new(),
        tx_type: "cleanup".to_string(),
        entries: Vec::new(),
        undone: false,
        undone_at: None,
    };

    let mut errors = Vec::new();
    let mut valid_paths: Vec<String> = Vec::new();
    let mut junk_rule_ids: Vec<String> = Vec::new();
    let mut seen = HashSet::new();

    for raw in paths {
        let trimmed = raw.trim();
        let key = normalize_path_key(trimmed);
        if key.is_empty() || !seen.insert(key) {
            continue;
        }
        if is_system_junk_path(trimmed) {
            let rule_id = trimmed[SYSTEM_JUNK_PATH_PREFIX.len()..].trim();
            if !rule_id.is_empty() {
                junk_rule_ids.push(rule_id.to_string());
            }
            continue;
        }
        if is_unsafe_recycle_target(trimmed) {
            let msg = format!("拒绝回收不安全路径: {trimmed}");
            errors.push(msg.clone());
            rec.entries.push(TransactionEntry {
                source_path: trimmed.to_string(),
                target_path: "RecycleBin".to_string(),
                action: "recycle".to_string(),
                ok: false,
                error: Some(msg),
            });
            continue;
        }
        if !path_exists_on_disk(Path::new(trimmed)) {
            let msg = format!("目标不存在: {trimmed}");
            errors.push(msg.clone());
            rec.entries.push(TransactionEntry {
                source_path: trimmed.to_string(),
                target_path: "RecycleBin".to_string(),
                action: "recycle".to_string(),
                ok: false,
                error: Some(msg),
            });
            continue;
        }
        valid_paths.push(trimmed.to_string());
    }

    if !valid_paths.is_empty() {
        let _ = sh_recycle_batch(&valid_paths);
    }

    let mut ok_count = 0usize;
    let mut notify_dirs: BTreeSet<PathBuf> = BTreeSet::new();

    for p in &valid_paths {
        let path_ref = Path::new(p);
        let mut gone = !path_exists_on_disk(path_ref);
        let mut err_msg: Option<String> = None;

        if !gone {
            match sh_recycle_batch(std::slice::from_ref(p)) {
                Ok(()) => {
                    gone = !path_exists_on_disk(path_ref);
                    if !gone {
                        err_msg = Some(format!("移入回收站后文件仍存在于磁盘: {p}"));
                    }
                }
                Err(e) => {
                    gone = !path_exists_on_disk(path_ref);
                    if !gone {
                        err_msg = Some(format!("移入回收站失败 ({p}): {e}"));
                    }
                }
            }
        }

        if gone {
            ok_count += 1;
            if let Some(parent) = path_ref.parent() {
                notify_dirs.insert(parent.to_path_buf());
            }
            rec.entries.push(TransactionEntry {
                source_path: p.clone(),
                target_path: "RecycleBin".to_string(),
                action: "recycle".to_string(),
                ok: true,
                error: None,
            });
        } else {
            let msg = err_msg.unwrap_or_else(|| format!("回收站清理失败: {p}"));
            errors.push(msg.clone());
            rec.entries.push(TransactionEntry {
                source_path: p.clone(),
                target_path: "RecycleBin".to_string(),
                action: "recycle".to_string(),
                ok: false,
                error: Some(msg),
            });
        }
    }

    // Safely clean any selected curated system-junk / Recycle Bin categories via audited startup_junk cleaner
    if !junk_rule_ids.is_empty() {
        let (cats, unknown) = build_selected_junk_categories_for_ids(&junk_rule_ids);
        for unk in unknown {
            let msg = format!("拒绝清理未知系统垃圾标识: {unk}");
            errors.push(msg.clone());
            rec.entries.push(TransactionEntry {
                source_path: format!("{SYSTEM_JUNK_PATH_PREFIX}{unk}"),
                target_path: "SystemJunkClean".to_string(),
                action: "system_junk".to_string(),
                ok: false,
                error: Some(msg),
            });
        }
        for cat in &cats {
            let exec = startup_junk::clean_selected_junk(std::slice::from_ref(cat));
            if exec.failed == 0 && exec.succeeded > 0 {
                ok_count += 1;
                rec.entries.push(TransactionEntry {
                    source_path: format!("{SYSTEM_JUNK_PATH_PREFIX}{}", cat.id),
                    target_path: "SystemJunkClean".to_string(),
                    action: "system_junk".to_string(),
                    ok: true,
                    error: None,
                });
            } else {
                let msg = exec
                    .messages
                    .first()
                    .cloned()
                    .unwrap_or_else(|| format!("系统缓存清理未完全成功: {}", cat.name));
                errors.push(msg.clone());
                rec.entries.push(TransactionEntry {
                    source_path: format!("{SYSTEM_JUNK_PATH_PREFIX}{}", cat.id),
                    target_path: "SystemJunkClean".to_string(),
                    action: "system_junk".to_string(),
                    ok: false,
                    error: Some(msg),
                });
            }
        }
    }

    let fail_count = rec.entries.iter().filter(|e| !e.ok).count();
    rec.title = format!("体检清理 {ok_count} 项");

    if !rec.entries.is_empty() {
        let _ = record_transaction_to(tx_path, rec.clone());
    }

    if notify_shell && ok_count > 0 {
        for dir in notify_dirs {
            notify_desktop_dir_changed(&dir);
        }
    }

    (ok_count, fail_count, errors, rec)
}

fn sh_recycle_batch(paths: &[String]) -> Result<(), String> {
    if paths.is_empty() {
        return Ok(());
    }
    let mut double_null: Vec<u16> = Vec::new();
    for p in paths {
        double_null.extend(OsStr::new(p).encode_wide());
        double_null.push(0);
    }
    double_null.push(0);

    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(double_null.as_ptr()),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI).0 as u16,
        ..Default::default()
    };

    let rc = unsafe { SHFileOperationW(&mut op) };
    if rc != 0 {
        return Err(format!("SHFileOperationW returned error code {rc}"));
    }
    if op.fAnyOperationsAborted.as_bool() {
        return Err("Recycle operation was aborted".to_string());
    }
    Ok(())
}

// ============================================================================
// Tab 2: Loose-File Smart Organizer & `transactions.json` Undo Stack
// ============================================================================

/// Maps a loose desktop item to `(target_folder_name, file_type_group, file_type_label)`
/// matching C# `DesktopEngine.GetLooseFileTargetFolder` & `BuildLooseFilePlan` 1:1.
pub fn classify_loose_file_target(
    item: &CleanupDesktopItem,
) -> (&'static str, &'static str, &'static str) {
    let group = match item.file_type_group.as_str() {
        "images_media" => "images_media",
        "documents" => "documents",
        "archives" => "archives",
        "temp_debug" => "temp_debug",
        "other_files" => "other_files",
        _ => classify_file_type_group(&item.kind, &item.extension, &item.name),
    };
    let ext = item.extension.to_ascii_lowercase();

    match group {
        "images_media" => {
            let folder = if matches!(ext.as_str(), ".har" | ".json" | ".html") {
                "【开发与抓包临时】"
            } else {
                "【散落图片与素材】"
            };
            (folder, "images_media", "图片/影音")
        }
        "temp_debug" => {
            let folder = if matches!(ext.as_str(), ".har" | ".json" | ".html") {
                "【开发与抓包临时】"
            } else {
                "【散落图片与素材】"
            };
            (folder, "temp_debug", "临时/抓包")
        }
        "documents" => {
            let folder = if item.zone_id.eq_ignore_ascii_case("ecommerce") {
                "【电商表格与关键词】"
            } else if matches!(ext.as_str(), ".json" | ".html") {
                "【开发与抓包临时】"
            } else {
                "【文档与表格】"
            };
            (folder, "documents", "文档/表格")
        }
        "archives" => ("【压缩包归档】", "archives", "压缩包"),
        _ => ("【其他散落文件】", "other_files", "其他文件"),
    }
}

/// Builds the loose-file archive preview plan (`selected = true` for every strict loose file).
pub fn build_loose_file_plan(
    items: &[CleanupDesktopItem],
    user_desktop: &Path,
) -> Vec<LooseFilePlanItem> {
    items
        .iter()
        .filter(|i| i.is_loose_file)
        .map(|item| {
            let (folder, group, label) = classify_loose_file_target(item);
            let target_path = user_desktop
                .join(folder)
                .join(&item.name)
                .to_string_lossy()
                .into_owned();
            LooseFilePlanItem {
                item_id: item.id.clone(),
                item_name: item.name.clone(),
                source_path: item.full_path.clone(),
                target_folder_name: folder.to_string(),
                target_path,
                file_type_group: group.to_string(),
                file_type_label: label.to_string(),
                size_bytes: item.size_bytes,
                selected: true,
            }
        })
        .collect()
}

/// Returns `%APPDATA%\DeskPilot\transactions.json`, falling back to `<exe_dir>\data\transactions.json`.
pub fn transactions_path() -> PathBuf {
    if let Ok(appdata) = std::env::var("APPDATA") {
        let trimmed = appdata.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed)
                .join("DeskPilot")
                .join("transactions.json");
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            return dir.join("data").join("transactions.json");
        }
    }
    PathBuf::from("data").join("transactions.json")
}

/// Loads transaction history from `%APPDATA%\DeskPilot\transactions.json` (falling back to `.bak`).
pub fn load_transactions() -> Vec<TransactionRecord> {
    load_transactions_from(&transactions_path())
}

/// Atomically saves transaction history (capped at 100 newest records) with `.tmp` + `.bak` safety.
pub fn save_transactions(records: &[TransactionRecord]) -> Result<(), String> {
    save_transactions_to(&transactions_path(), records)
}

/// Prepends `rec` to `transactions.json`, keeping at most 100 newest records.
pub fn record_transaction(rec: TransactionRecord) -> Result<(), String> {
    record_transaction_to(&transactions_path(), rec)
}

pub(crate) fn load_transactions_from(path: &Path) -> Vec<TransactionRecord> {
    if let Some(list) = try_read_transactions_file(path) {
        return list;
    }
    let bak = append_path_suffix(path, ".bak");
    try_read_transactions_file(&bak).unwrap_or_default()
}

fn try_read_transactions_file(path: &Path) -> Option<Vec<TransactionRecord>> {
    let raw = fs::read_to_string(path).ok()?;
    let trimmed = raw.trim_start_matches('\u{FEFF}').trim();
    if trimmed.is_empty() {
        return None;
    }
    serde_json::from_str::<Vec<TransactionRecord>>(trimmed).ok()
}

pub(crate) fn save_transactions_to(
    path: &Path,
    records: &[TransactionRecord],
) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| {
                format!(
                    "Failed to create transactions directory {}: {e}",
                    parent.display()
                )
            })?;
        }
    }

    let capped = &records[..records.len().min(MAX_TRANSACTIONS)];
    let json_text = serde_json::to_string_pretty(capped)
        .map_err(|e| format!("Failed to serialize transactions JSON: {e}"))?;

    let tmp_path = append_path_suffix(path, ".tmp");
    let bak_path = append_path_suffix(path, ".bak");

    fs::write(&tmp_path, json_text.as_bytes()).map_err(|e| {
        format!(
            "Failed to write temporary transactions {}: {e}",
            tmp_path.display()
        )
    })?;

    if path.exists() {
        let _ = fs::copy(path, &bak_path);
    }

    if let Err(win_err) = atomic_replace_windows(&tmp_path, path) {
        if let Err(copy_err) = fs::copy(&tmp_path, path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!(
                "Failed to replace {}: {win_err}; fallback copy failed: {copy_err}",
                path.display()
            ));
        }
        let _ = fs::remove_file(&tmp_path);
    }

    Ok(())
}

pub(crate) fn record_transaction_to(path: &Path, rec: TransactionRecord) -> Result<(), String> {
    let mut all = load_transactions_from(path);
    all.insert(0, rec);
    if all.len() > MAX_TRANSACTIONS {
        all.truncate(MAX_TRANSACTIONS);
    }
    save_transactions_to(path, &all)
}

/// Returns a conflict-free destination path:
/// `{stem} (1){ext}` .. `{stem} (998){ext}`, then timestamp suffix fallback.
pub fn get_unique_path(dest: &Path) -> PathBuf {
    if !path_exists_on_disk(dest) {
        return dest.to_path_buf();
    }

    let dir = dest.parent().unwrap_or_else(|| Path::new(""));
    let stem = dest
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = dest
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();

    for i in 1..999 {
        let cand = dir.join(format!("{stem} ({i}){ext}"));
        if !path_exists_on_disk(&cand) {
            return cand;
        }
    }

    let ticks = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    dir.join(format!("{stem}_{ticks}{ext}"))
}

/// Executes selected loose-file moves into their managed archive folders, writes an `"organize"`
/// transaction to `transactions.json`, and notifies Explorer (`SHCNE_UPDATEDIR`).
pub fn execute_loose_file_moves(
    selected: &[LooseFilePlanItem],
    self_root: Option<&Path>,
) -> (usize, usize, Vec<String>, Option<TransactionRecord>) {
    execute_loose_file_moves_at(selected, self_root, &transactions_path(), true)
}

pub(crate) fn execute_loose_file_moves_at(
    selected: &[LooseFilePlanItem],
    self_root: Option<&Path>,
    tx_path: &Path,
    notify_shell: bool,
) -> (usize, usize, Vec<String>, Option<TransactionRecord>) {
    let self_root_norm = self_root
        .map(|p| normalize_path_key(&p.to_string_lossy()))
        .filter(|s| !s.is_empty());

    let mut rec = TransactionRecord {
        id: new_transaction_id(),
        timestamp: local_timestamp_string(),
        title: String::new(),
        tx_type: "organize".to_string(),
        entries: Vec::new(),
        undone: false,
        undone_at: None,
    };

    let mut ok_count = 0usize;
    let mut fail_count = 0usize;
    let mut errors = Vec::new();
    let mut notify_dirs: BTreeSet<PathBuf> = BTreeSet::new();

    for it in selected {
        if !it.selected {
            continue;
        }
        let src_path = Path::new(&it.source_path);
        let src_norm = normalize_path_key(&it.source_path);
        if is_path_self_project(&src_norm, self_root_norm.as_deref()) || !src_path.is_file() {
            continue;
        }

        let dest = get_unique_path(Path::new(&it.target_path));
        match safe_move_path(src_path, &dest) {
            Ok(()) => {
                ok_count += 1;
                if let Some(parent) = src_path.parent() {
                    notify_dirs.insert(parent.to_path_buf());
                }
                rec.entries.push(TransactionEntry {
                    source_path: it.source_path.clone(),
                    target_path: dest.to_string_lossy().into_owned(),
                    action: "move".to_string(),
                    ok: true,
                    error: None,
                });
            }
            Err(e) => {
                fail_count += 1;
                let msg = format!("移动失败 ({}): {e}", it.item_name);
                errors.push(msg.clone());
                rec.entries.push(TransactionEntry {
                    source_path: it.source_path.clone(),
                    target_path: it.target_path.clone(),
                    action: "move".to_string(),
                    ok: false,
                    error: Some(msg),
                });
            }
        }
    }

    if rec.entries.is_empty() {
        return (0, 0, errors, None);
    }

    rec.title = format!("散落文件归档 {ok_count} 项");
    if let Err(e) = record_transaction_to(tx_path, rec.clone()) {
        errors.push(format!("写入撤销日志失败: {e}"));
    }

    if notify_shell && ok_count > 0 {
        if let Some(desktop) = user_desktop_dir() {
            notify_dirs.insert(desktop);
        }
        for dir in notify_dirs {
            notify_desktop_dir_changed(&dir);
        }
    }

    (ok_count, fail_count, errors, Some(rec))
}

/// Undoes a recorded move/organize transaction by `tx_id`:
/// refuses `"cleanup"` and already-undone transactions, restores entries in reverse order using
/// `get_unique_path`, deletes emptied archive parent directories ONLY when completely empty,
/// marks `Undone = true` + `UndoneAt` if at least one item was restored, and calls `SHChangeNotify`.
pub fn undo_transaction(tx_id: &str) -> Result<String, String> {
    undo_transaction_at(tx_id, &transactions_path(), true)
}

pub(crate) fn undo_transaction_at(
    tx_id: &str,
    tx_path: &Path,
    notify_shell: bool,
) -> Result<String, String> {
    let mut all = load_transactions_from(tx_path);
    let Some(idx) = all.iter().position(|r| r.id == tx_id) else {
        return Err("未找到该操作记录".to_string());
    };

    if all[idx].undone {
        return Err("该批操作已经撤销过".to_string());
    }
    if all[idx].tx_type.eq_ignore_ascii_case("cleanup") {
        return Err("回收站清理项请直接在 Windows 回收站中还原".to_string());
    }

    let mut restored = 0usize;
    let mut failed = 0usize;
    let mut notify_dirs: BTreeSet<PathBuf> = BTreeSet::new();

    for entry in all[idx].entries.iter().rev() {
        if !entry.ok {
            continue;
        }
        let target_path = Path::new(&entry.target_path);
        if path_exists_on_disk(target_path) {
            let old_parent = target_path.parent().map(Path::to_path_buf);
            let restored_dest = get_unique_path(Path::new(&entry.source_path));
            match safe_move_path(target_path, &restored_dest) {
                Ok(()) => {
                    if let Some(dir) = old_parent {
                        clean_empty_dir(&dir);
                    }
                    if let Some(parent) = restored_dest.parent() {
                        notify_dirs.insert(parent.to_path_buf());
                    }
                    restored += 1;
                }
                Err(_) => {
                    failed += 1;
                }
            }
        } else {
            failed += 1;
        }
    }

    if restored > 0 {
        all[idx].undone = true;
        all[idx].undone_at = Some(local_timestamp_string());
        save_transactions_to(tx_path, &all)?;

        if notify_shell {
            if let Some(desktop) = user_desktop_dir() {
                notify_dirs.insert(desktop);
            }
            for dir in notify_dirs {
                notify_desktop_dir_changed(&dir);
            }
        }
    }

    if failed > 0 {
        Ok(format!("已撤销并还原 {restored} 项（{failed} 项失败）"))
    } else {
        Ok(format!("已撤销并还原 {restored} 项"))
    }
}

fn safe_move_path(src: &Path, dest: &Path) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("create_dir_all {}: {e}", parent.display()))?;
        }
    }
    match fs::rename(src, dest) {
        Ok(()) => Ok(()),
        Err(rename_err) => {
            // Cross-volume fallback for regular files.
            if src.is_file() {
                fs::copy(src, dest).map_err(|e| {
                    format!("rename failed ({rename_err}); copy fallback failed: {e}")
                })?;
                fs::remove_file(src).map_err(|e| {
                    let _ = fs::remove_file(dest);
                    format!("copied but failed to remove source: {e}")
                })?;
                Ok(())
            } else {
                Err(rename_err.to_string())
            }
        }
    }
}

fn clean_empty_dir(dir: &Path) {
    let Ok(mut rd) = fs::read_dir(dir) else {
        return;
    };
    if rd.next().is_none() {
        let _ = fs::remove_dir(dir);
    }
}

fn path_exists_on_disk(path: &Path) -> bool {
    path.exists() || fs::symlink_metadata(path).is_ok()
}

fn local_timestamp_string() -> String {
    let st = unsafe { GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
    )
}

fn new_transaction_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let pid = std::process::id();
    let seq = TX_SEQ.fetch_add(1, Ordering::Relaxed) as u32;
    format!("{nanos:016x}{pid:08x}{seq:08x}")
}

fn append_path_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut os = OsString::from(path.as_os_str());
    os.push(suffix);
    PathBuf::from(os)
}

fn atomic_replace_windows(src_tmp: &Path, dst: &Path) -> Result<(), String> {
    let src_w: Vec<u16> = src_tmp
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let dst_w: Vec<u16> = dst
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        MoveFileExW(
            PCWSTR(src_w.as_ptr()),
            PCWSTR(dst_w.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    }
    .map_err(|e| format!("MoveFileExW failed: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop_scan::{inspect_directory_for_cleanup, is_strict_loose_data_file};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir_for(tag: &str) -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "deskpilot_cleanup_store_{}_{}_{}",
            std::process::id(),
            tag,
            id
        ));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    fn mk_item(id: &str, name: &str, kind: &str, ext: &str, size_bytes: u64) -> CleanupDesktopItem {
        CleanupDesktopItem {
            id: id.to_string(),
            name: name.to_string(),
            display_name: name.to_string(),
            full_path: format!(r"C:\Users\Demo\Desktop\{name}"),
            source: "user".to_string(),
            kind: kind.to_string(),
            is_dir: kind == "directory",
            extension: ext.to_string(),
            size_bytes,
            size_approx: false,
            file_count: if kind == "directory" { 0 } else { 1 },
            modified_secs: 1_700_000_000,
            days_since_modified: 12,
            is_protected: false,
            is_self_project: false,
            is_pinned_tile: false,
            shortcut_target: None,
            is_broken_shortcut: false,
            is_empty: false,
            is_loose_file: false,
            zone_id: "tools".to_string(),
            file_type_group: classify_file_type_group(kind, ext, name).to_string(),
            top_children: Vec::new(),
        }
    }

    #[test]
    fn radar_runs_all_six_engines_health_score_secure_move_zero_and_dedup_reclaim() {
        let mut broken = mk_item("i1", "OldApp.lnk", "shortcut", ".lnk", 2_000);
        broken.is_broken_shortcut = true;
        broken.shortcut_target = Some(r"C:\Missing\OldApp.exe".to_string());

        let mut empty_dir = mk_item("i2", "EmptyFolder", "directory", "", 0);
        empty_dir.is_empty = true;

        let mut dup_new = mk_item("i3", "微信.lnk", "shortcut", ".lnk", 1_500);
        dup_new.display_name = "微信".to_string();
        dup_new.shortcut_target = Some(r"C:\Program Files\Tencent\WeChat\WeChat.exe".to_string());
        dup_new.modified_secs = 2_000_000_000;

        let mut dup_old = mk_item("i4", "WeChat (2).lnk", "shortcut", ".lnk", 1_200);
        dup_old.display_name = "WeChat (2)".to_string();
        dup_old.shortcut_target = Some(r"C:\Program Files\Tencent\WeChat\WeChat.exe".to_string());
        dup_old.modified_secs = 1_500_000_000;

        let extracted_dir = mk_item("i5", "MyTool", "directory", "", 10_000);
        let redundant_zip = mk_item("i6", "MyTool-portable.zip", "file", ".zip", 5_000_000);

        let har_file = mk_item("i7", "trace.har", "file", ".har", 3_000_000);
        let dup_exe = mk_item("i8", "installer (1).exe", "file", ".exe", 4_000_000);
        let unnamed_dir = mk_item("i9", "新建文件夹 (2)", "directory", "", 10_000);
        let digits_file = mk_item("i10", "7777777", "file", "", 4_096);

        let secret = mk_item("i11", "deepseek_key.txt", "file", ".txt", 90 * 1024 * 1024);
        let large_cold = mk_item("i12", "RawFootage.mp4", "file", ".mp4", 120 * 1024 * 1024);

        // Protected item must never produce findings
        let mut protected_broken = mk_item("i13", "Protected.lnk", "shortcut", ".lnk", 1_000);
        protected_broken.is_broken_shortcut = true;
        protected_broken.is_protected = true;

        let items = vec![
            broken,
            empty_dir,
            dup_new,
            dup_old,
            extracted_dir,
            redundant_zip,
            har_file,
            dup_exe,
            unnamed_dir,
            digits_file,
            secret,
            large_cold,
            protected_broken,
        ];

        let summary = analyze_cleanup(&items);

        // Verify all engines fired:
        let engines: HashSet<&str> = summary.findings.iter().map(|f| f.engine.as_str()).collect();
        assert!(engines.contains("broken_shortcut"));
        assert!(engines.contains("empty_item"));
        assert!(engines.contains("duplicate_shortcut"));
        assert!(engines.contains("redundant_archive"));
        assert!(engines.contains("temp_clutter"));
        assert!(engines.contains("sensitive_secret"));
        assert!(engines.contains("large_cold"));

        // Protected item excluded
        assert!(summary.findings.iter().all(|f| f.item_id != "i13"));

        // Duplicate shortcut kept newer i3 and flagged older i4
        let dup_finding = summary
            .findings
            .iter()
            .find(|f| f.engine == "duplicate_shortcut")
            .unwrap();
        assert_eq!(dup_finding.item_id, "i4");

        // Security secret has reclaim_bytes == 0 and SecureMove, and did NOT duplicate into large_cold
        let sec_findings: Vec<&CleanupFinding> = summary
            .findings
            .iter()
            .filter(|f| f.item_id == "i11")
            .collect();
        assert_eq!(sec_findings.len(), 1);
        assert_eq!(sec_findings[0].severity, CleanupSeverity::Security);
        assert_eq!(sec_findings[0].safe_action, CleanupSafeAction::SecureMove);
        assert_eq!(sec_findings[0].reclaim_bytes, 0);

        // Temp clutter inspect vs recycle actions
        let unnamed = summary.findings.iter().find(|f| f.item_id == "i9").unwrap();
        assert_eq!(unnamed.safe_action, CleanupSafeAction::Inspect);
        let digits = summary.findings.iter().find(|f| f.item_id == "i10").unwrap();
        assert_eq!(digits.safe_action, CleanupSafeAction::Inspect);
        let har = summary.findings.iter().find(|f| f.item_id == "i7").unwrap();
        assert_eq!(har.safe_action, CleanupSafeAction::Recycle);
        let exe = summary.findings.iter().find(|f| f.item_id == "i8").unwrap();
        assert_eq!(exe.safe_action, CleanupSafeAction::Recycle);

        // Counts: crit=2 (i1,i2), sec=1 (i11), rec=2 (i4,i6), rev=4 (i7,i8,i9,i10), opt=1 (i12)
        assert_eq!(summary.counts, [2, 1, 2, 4, 1]);

        // Sort order: Critical -> Security -> Recommended -> Review -> Optimize
        let ranks: Vec<usize> = summary.findings.iter().map(|f| f.severity.rank()).collect();
        let mut sorted_ranks = ranks.clone();
        sorted_ranks.sort();
        assert_eq!(ranks, sorted_ranks);

        // Deduped total_reclaim_bytes sums ONLY Critical | Recommended | Review (excludes Security & Optimize)
        let expected_reclaim = 2_000 + 0 + 1_200 + 5_000_000 + 3_000_000 + 4_000_000 + 10_000 + 4_096;
        assert_eq!(summary.total_reclaim_bytes, expected_reclaim);

        // Health score: 100 - (2*5.0 + 2*3.5 + 4*1.8 + 1*5.0 + 0) = 100 - 29.2 = 70.8 -> 71
        assert_eq!(summary.health_score, 71);
    }

    #[test]
    fn strict_loose_file_whitelist_denies_launchers_code_and_allows_data() {
        // Hard denied
        assert!(!is_strict_loose_data_file("", "README"));
        assert!(!is_strict_loose_data_file(".lnk", "Chrome.lnk"));
        assert!(!is_strict_loose_data_file(".exe", "setup.exe"));
        assert!(!is_strict_loose_data_file(".rs", "main.rs"));
        assert!(!is_strict_loose_data_file(".py", "script.py"));
        assert!(!is_strict_loose_data_file(".rdp", "prod.rdp"));
        assert!(!is_strict_loose_data_file(".key", "id.key"));
        assert!(!is_strict_loose_data_file(".unknownext", "mystery.unknownext"));

        // Strictly allowed
        assert!(is_strict_loose_data_file(".png", "banner.png"));
        assert!(is_strict_loose_data_file(".pdf", "manual.pdf"));
        assert!(is_strict_loose_data_file(".zip", "backup.zip"));
        assert!(is_strict_loose_data_file(".har", "capture.har"));
        assert!(is_strict_loose_data_file(".dat", ".temp_preview.dat"));
        assert!(is_strict_loose_data_file(".dat", "img_upscayl_4x.dat"));
    }

    #[test]
    fn classify_loose_file_target_matches_exact_archive_folders() {
        let mut ecom_doc = mk_item("d1", "sku_orders.xlsx", "file", ".xlsx", 1024);
        ecom_doc.zone_id = "ecommerce".to_string();
        assert_eq!(
            classify_loose_file_target(&ecom_doc),
            ("【电商表格与关键词】", "documents", "文档/表格")
        );

        let regular_doc = mk_item("d2", "report.pdf", "file", ".pdf", 1024);
        assert_eq!(
            classify_loose_file_target(&regular_doc),
            ("【文档与表格】", "documents", "文档/表格")
        );

        let har = mk_item("d3", "api.har", "file", ".har", 2048);
        assert_eq!(
            classify_loose_file_target(&har),
            ("【开发与抓包临时】", "temp_debug", "临时/抓包")
        );

        let zip = mk_item("d4", "pack.zip", "file", ".zip", 4096);
        assert_eq!(
            classify_loose_file_target(&zip),
            ("【压缩包归档】", "archives", "压缩包")
        );

        let png = mk_item("d5", "poster.png", "file", ".png", 8192);
        assert_eq!(
            classify_loose_file_target(&png),
            ("【散落图片与素材】", "images_media", "图片/影音")
        );
    }

    #[test]
    fn inspect_directory_marks_skip_dirs_non_empty_and_truly_empty_dirs_empty() {
        let root = temp_dir_for("dir_insp");
        let empty = root.join("empty_one");
        fs::create_dir_all(empty.join("sub_empty")).unwrap();
        let insp_empty = inspect_directory_for_cleanup(&empty);
        assert!(insp_empty.is_empty);
        assert!(!insp_empty.approx);
        assert_eq!(insp_empty.file_count, 0);

        let with_node_modules = root.join("proj_with_skip");
        fs::create_dir_all(with_node_modules.join("node_modules")).unwrap();
        let insp_skip = inspect_directory_for_cleanup(&with_node_modules);
        assert!(!insp_skip.is_empty);
        assert!(insp_skip.approx);
        assert!(insp_skip.file_count >= 1);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn loose_file_moves_unique_path_transactions_roundtrip_and_undo_cleanup() {
        let root = temp_dir_for("tx_undo");
        let desktop = root.join("Desktop");
        let tx_path = root.join("transactions.json");
        fs::create_dir_all(&desktop).unwrap();

        let src_png = desktop.join("shot.png");
        let src_zip = desktop.join("bundle.zip");
        fs::write(&src_png, b"png-bytes").unwrap();
        fs::write(&src_zip, b"zip-bytes").unwrap();

        // Pre-seed a conflicting file inside 【散落图片与素材】 to test get_unique_path
        let img_archive = desktop.join("【散落图片与素材】");
        fs::create_dir_all(&img_archive).unwrap();
        let existing_conflict = img_archive.join("shot.png");
        fs::write(&existing_conflict, b"existing-conflict").unwrap();

        let mut i_png = mk_item("p1", "shot.png", "file", ".png", 9);
        i_png.full_path = src_png.to_string_lossy().into_owned();
        i_png.is_loose_file = true;

        let mut i_zip = mk_item("p2", "bundle.zip", "file", ".zip", 9);
        i_zip.full_path = src_zip.to_string_lossy().into_owned();
        i_zip.is_loose_file = true;

        let plan = build_loose_file_plan(&[i_png, i_zip], &desktop);
        assert_eq!(plan.len(), 2);
        assert!(plan.iter().all(|p| p.selected));

        let (ok, fail, errs, rec_opt) =
            execute_loose_file_moves_at(&plan, None, &tx_path, false);
        assert_eq!(ok, 2);
        assert_eq!(fail, 0);
        assert!(errs.is_empty());
        let rec = rec_opt.expect("transaction recorded");
        assert_eq!(rec.tx_type, "organize");
        assert!(!rec.undone);

        // Conflict-safe path should be "shot (1).png", leaving original conflict untouched
        let moved_png = img_archive.join("shot (1).png");
        let zip_archive = desktop.join("【压缩包归档】");
        let moved_zip = zip_archive.join("bundle.zip");
        assert!(moved_png.is_file());
        assert!(existing_conflict.is_file());
        assert!(moved_zip.is_file());
        assert!(!src_png.exists());
        assert!(!src_zip.exists());

        // Verify transactions.json PascalCase round-trip
        let raw_json = fs::read_to_string(&tx_path).unwrap();
        assert!(raw_json.contains("\"Id\""));
        assert!(raw_json.contains("\"Timestamp\""));
        assert!(raw_json.contains("\"Type\": \"organize\""));
        assert!(raw_json.contains("\"SourcePath\""));
        assert!(raw_json.contains("\"TargetPath\""));
        assert!(raw_json.contains("\"Undone\": false"));

        let loaded = load_transactions_from(&tx_path);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].id, rec.id);

        // Undo the organize transaction
        let undo_msg = undo_transaction_at(&rec.id, &tx_path, false).expect("undo ok");
        assert!(undo_msg.contains("2"));
        assert!(src_png.is_file());
        assert!(src_zip.is_file());
        assert!(!moved_png.exists());
        assert!(!moved_zip.exists());

        // 【压缩包归档】 became completely empty -> deleted!
        // 【散落图片与素材】 still has existing_conflict -> preserved!
        assert!(!zip_archive.exists());
        assert!(img_archive.is_dir());
        assert!(existing_conflict.is_file());

        // Re-undoing same transaction must be refused
        assert!(undo_transaction_at(&rec.id, &tx_path, false).is_err());

        // Cleanup-type transaction must also be refused by undo
        let cleanup_tx = TransactionRecord {
            id: "cleanup_tx_1".to_string(),
            timestamp: local_timestamp_string(),
            title: "回收站清理 1 项".to_string(),
            tx_type: "cleanup".to_string(),
            entries: vec![TransactionEntry {
                source_path: r"C:\Users\Demo\Desktop\gone.txt".to_string(),
                target_path: "RecycleBin".to_string(),
                action: "recycle".to_string(),
                ok: true,
                error: None,
            }],
            undone: false,
            undone_at: None,
        };
        record_transaction_to(&tx_path, cleanup_tx).unwrap();
        let err = undo_transaction_at("cleanup_tx_1", &tx_path, false).unwrap_err();
        assert!(err.contains("回收站"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn radar_detects_new_temp_clutter_rules_downloads_installers_numbered_and_screenshots() {
        let mut crdl = mk_item("t1", "video.crdownload", "file", ".crdownload", 2_000_000);
        crdl.days_since_modified = 1;

        let tmp = mk_item("t2", "cache_dump.tmp", "file", ".tmp", 500_000);
        let bak = mk_item("t3", "notes.bak", "file", ".bak", 12_000);

        let mut stale_msi = mk_item("t4", "node-v20.msi", "file", ".msi", 40_000_000);
        stale_msi.days_since_modified = 20;

        let mut fresh_msi = mk_item("t5", "fresh.msi", "file", ".msi", 30_000_000);
        fresh_msi.days_since_modified = 3;

        let mut stale_setup = mk_item("t6", "WeChatSetup.exe", "file", ".exe", 60_000_000);
        stale_setup.days_since_modified = 30;

        let double_num = mk_item("t7", "report (1) (2).pdf", "file", ".pdf", 1_000_000);

        let orig_dir = mk_item("t8", "DesignAssets", "directory", "", 5_000_000);
        let dup_dir = mk_item("t9", "DesignAssets (2)", "directory", "", 5_000_000);

        let mut old_shot = mk_item("t10", "微信图片_20250101.png", "file", ".png", 3_000_000);
        old_shot.days_since_modified = 45;

        let mut recent_shot = mk_item("t11", "Screenshot_20261229.png", "file", ".png", 2_000_000);
        recent_shot.days_since_modified = 5;

        let items = vec![
            crdl,
            tmp,
            bak,
            stale_msi,
            fresh_msi,
            stale_setup,
            double_num,
            orig_dir,
            dup_dir,
            old_shot,
            recent_shot,
        ];

        let summary = analyze_cleanup(&items);
        let flagged: HashMap<&str, &CleanupFinding> = summary
            .findings
            .iter()
            .map(|f| (f.item_id.as_str(), f))
            .collect();

        // Incomplete downloads & .tmp -> Recommended + Recycle
        assert_eq!(flagged.get("t1").unwrap().severity, CleanupSeverity::Recommended);
        assert_eq!(flagged.get("t2").unwrap().severity, CleanupSeverity::Recommended);
        // .bak -> Review + Recycle
        assert_eq!(flagged.get("t3").unwrap().severity, CleanupSeverity::Review);
        // Stale .msi and stale Setup.exe (>14d) flagged; fresh .msi (3d) NOT flagged
        assert_eq!(flagged.get("t4").unwrap().severity, CleanupSeverity::Review);
        assert!(!flagged.contains_key("t5"));
        assert_eq!(flagged.get("t6").unwrap().severity, CleanupSeverity::Review);
        // Double parenthesized number & duplicate-numbered sibling dir flagged; original dir NOT flagged
        assert_eq!(flagged.get("t7").unwrap().severity, CleanupSeverity::Review);
        assert!(!flagged.contains_key("t8"));
        assert_eq!(flagged.get("t9").unwrap().severity, CleanupSeverity::Review);
        // Old screenshot (>30d) flagged; recent screenshot (5d) NOT flagged
        assert_eq!(flagged.get("t10").unwrap().severity, CleanupSeverity::Review);
        assert!(!flagged.contains_key("t11"));
    }

    #[test]
    fn radar_fuses_system_junk_and_recycle_bin_with_score_and_optimize_bytes() {
        let large_dir = mk_item("big1", "4K_Assets", "directory", "", 600 * 1024 * 1024);

        let sys_junk = vec![
            JunkCategoryInfo {
                id: "browser_cache".to_string(),
                group: JunkGroup::Browser,
                name: "浏览器网页与代码缓存".to_string(),
                description: "Chrome/Edge 缓存".to_string(),
                risk_badge: "安全推荐".to_string(),
                requires_admin: false,
                default_selected: true,
                selected: false,
                paths: vec![r"C:\Users\Demo\AppData\Local\Google\Chrome\Cache".to_string()],
                file_patterns: Vec::new(),
                size_bytes: 800 * 1024 * 1024, // 800 MiB
                file_count: 4200,
                truncated: false,
                is_recycle_bin: false,
                is_orphan_app: false,
                open_dir: r"C:\Users\Demo\AppData\Local\Google\Chrome\Cache".to_string(),
            },
            JunkCategoryInfo {
                id: "recycle_bin".to_string(),
                group: JunkGroup::Recycle,
                name: "Windows 回收站".to_string(),
                description: "回收站待清空内容".to_string(),
                risk_badge: "谨慎确认".to_string(),
                requires_admin: false,
                default_selected: false,
                selected: false,
                paths: Vec::new(),
                file_patterns: Vec::new(),
                size_bytes: 400 * 1024 * 1024, // 400 MiB
                file_count: 35,
                truncated: false,
                is_recycle_bin: true,
                is_orphan_app: false,
                open_dir: String::new(),
            },
            JunkCategoryInfo {
                id: "user_temp".to_string(),
                group: JunkGroup::System,
                name: "用户临时文件".to_string(),
                description: "用户临时目录".to_string(),
                risk_badge: "安全推荐".to_string(),
                requires_admin: false,
                default_selected: true,
                selected: false,
                paths: vec![r"C:\Users\Demo\AppData\Local\Temp".to_string()],
                file_patterns: Vec::new(),
                size_bytes: 0, // empty -> must be excluded
                file_count: 0,
                truncated: false,
                is_recycle_bin: false,
                is_orphan_app: false,
                open_dir: String::new(),
            },
            JunkCategoryInfo {
                id: "ignored_gpu".to_string(),
                group: JunkGroup::Gpu,
                name: "已忽略的显卡缓存".to_string(),
                description: "应被白名单跳过".to_string(),
                risk_badge: "安全推荐".to_string(),
                requires_admin: false,
                default_selected: true,
                selected: false,
                paths: Vec::new(),
                file_patterns: Vec::new(),
                size_bytes: 100 * 1024 * 1024,
                file_count: 10,
                truncated: false,
                is_recycle_bin: false,
                is_orphan_app: false,
                open_dir: String::new(),
            },
        ];

        let mut protected = HashSet::new();
        protected.insert(normalize_path_key("deskpilot-junk://ignored_gpu"));

        let summary = analyze_cleanup_with_system_junk(&[large_dir], &sys_junk, &protected);

        assert_eq!(summary.findings.len(), 3); // browser_cache + recycle_bin + large_dir
        assert_eq!(summary.total_reclaim_bytes, 1_200 * 1024 * 1024);
        assert_eq!(summary.optimize_total_bytes, 600 * 1024 * 1024);
        assert!(
            summary.health_score < 85,
            "1.2 GB of system junk must visibly deduct health score, got {}",
            summary.health_score
        );

        let rb = summary
            .findings
            .iter()
            .find(|f| f.engine == "recycle_bin")
            .expect("recycle_bin fused");
        assert_eq!(rb.full_path, "deskpilot-junk://recycle_bin");
        assert_eq!(rb.reveal_path, "shell:RecycleBinFolder");
        assert_eq!(rb.severity, CleanupSeverity::Review);

        let browser = summary
            .findings
            .iter()
            .find(|f| f.engine == "system_junk")
            .expect("browser_cache fused");
        assert_eq!(browser.severity, CleanupSeverity::Recommended);
        assert_eq!(browser.full_path, "deskpilot-junk://browser_cache");
    }

    #[test]
    fn recycle_cleanup_paths_rejects_unknown_system_junk_id() {
        let root = temp_dir_for("unk_junk");
        let tx_path = root.join("tx.json");
        let (ok, fail, errs, _rec) = recycle_cleanup_paths_at(
            &["deskpilot-junk://nonexistent_rule".to_string()],
            &tx_path,
            false,
        );
        assert_eq!(ok, 0);
        assert_eq!(fail, 1);
        assert!(!errs.is_empty());
        let _ = fs::remove_dir_all(&root);
    }
}
