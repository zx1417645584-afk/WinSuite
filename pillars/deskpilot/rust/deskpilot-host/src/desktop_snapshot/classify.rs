use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

use crate::config::ZoneConfig;

use super::{
    LiveIconPlacement, LnkMetadata, PeVersionInfo, lookup_live_placement, normalize_ext,
    read_lnk_metadata, read_pe_version_info,
};

// ============================================================================
// Classifier Signals & Helpers (1:1 parity with DesktopEngine.Classify.cs)
// ============================================================================

fn find_zone_id(zones: &[ZoneConfig], id: &str) -> Option<String> {
    zones
        .iter()
        .find(|z| z.id.eq_ignore_ascii_case(id))
        .map(|z| z.id.clone())
}

fn is_manual_bento_zone(z: &ZoneConfig) -> bool {
    z.bento_group_kind.eq_ignore_ascii_case("manual_group")
}

fn find_auto_rule_zone_id(zones: &[ZoneConfig], id: &str) -> Option<String> {
    zones
        .iter()
        .find(|z| z.id.eq_ignore_ascii_case(id) && !is_manual_bento_zone(z))
        .map(|z| z.id.clone())
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack.contains(n))
}

fn is_core_virtual_system_icon(full_path: &str, display_label: &str, file_name: &str) -> bool {
    let lower_path = full_path.trim().to_lowercase();
    if lower_path.starts_with("shell:") {
        return true;
    }
    let lower_label = display_label.trim().to_lowercase();
    let lower_fname = file_name.trim().to_lowercase();
    let is_core_name = |s: &str| {
        matches!(
            s,
            "此电脑"
                | "this pc"
                | "我的电脑"
                | "计算机"
                | "computer"
                | "回收站"
                | "recycle bin"
                | "控制面板"
                | "control panel"
                | "网络"
                | "network"
        )
    };
    if is_core_name(&lower_label) || is_core_name(&lower_fname) {
        return true;
    }
    if lower_path.is_empty() {
        if lower_label == "用户" || lower_label == "user" {
            return true;
        }
        if let Ok(uname) = std::env::var("USERNAME") {
            let uk = uname.trim().to_lowercase();
            if !uk.is_empty() && (lower_label == uk || lower_fname == uk) {
                return true;
            }
        }
    }
    false
}

/// Parses the `URL=` target from a Windows `.url` shortcut (first 4 KB).
pub fn parse_url_file_target(full_path: &str) -> Option<String> {
    let mut f = File::open(full_path).ok()?;
    let mut buf = [0u8; 4096];
    let n = f.read(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf[..n]);
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.len() >= 4 && trimmed[..4].eq_ignore_ascii_case("url=") {
            let val = trimmed[4..].trim();
            if !val.is_empty() {
                return Some(val.to_string());
            }
        }
    }
    None
}

fn is_spreadsheet_ext(ext: &str) -> bool {
    matches!(ext, "xls" | "xlsx" | "xlsm" | "xlsb" | "csv" | "tsv")
}

fn is_design_media_ext(ext: &str) -> bool {
    matches!(
        ext,
        "png"
            | "jpg"
            | "jpeg"
            | "jfif"
            | "webp"
            | "avif"
            | "heic"
            | "gif"
            | "bmp"
            | "svg"
            | "ico"
            | "tif"
            | "tiff"
            | "psd"
            | "psb"
            | "ai"
            | "eps"
            | "fig"
            | "xd"
            | "sketch"
            | "blend"
            | "c4d"
            | "mp4"
            | "mov"
            | "mkv"
            | "avi"
            | "prproj"
            | "aep"
    )
}

fn is_audio_ext(ext: &str) -> bool {
    matches!(ext, "mp3" | "flac" | "wav" | "aac" | "ogg" | "m4a")
}

fn is_code_config_ext(ext: &str) -> bool {
    matches!(
        ext,
        "rs" | "cs"
            | "py"
            | "js"
            | "ts"
            | "tsx"
            | "jsx"
            | "go"
            | "java"
            | "cpp"
            | "c"
            | "h"
            | "html"
            | "css"
            | "sql"
            | "sh"
            | "ps1"
            | "bat"
            | "cmd"
            | "json"
            | "yaml"
            | "yml"
            | "toml"
            | "xml"
            | "ini"
            | "log"
    )
}

fn is_log_capture_ext(ext: &str) -> bool {
    matches!(ext, "log" | "har" | "pcap" | "pcapng" | "json" | "yaml" | "yml" | "ini" | "cfg" | "conf")
}

fn is_doc_archive_ext(ext: &str) -> bool {
    matches!(
        ext,
        "doc"
            | "docx"
            | "pdf"
            | "ppt"
            | "pptx"
            | "txt"
            | "md"
            | "rtf"
            | "zip"
            | "rar"
            | "7z"
            | "tar"
            | "gz"
    )
}

/// 1:1 Rust port of `DesktopEngine.Classify.cs` `ClassifyByUrlAndPeMetadata` (Lines 168-276).
/// Returns `Some(canonical_zone_id)` when a strong URL protocol/host or PE vendor/product/target rule matches.
pub fn classify_by_url_and_pe_metadata(
    display_label: &str,
    url_target: Option<&str>,
    shortcut_target: &str,
    shortcut_comment: &str,
    pe: &PeVersionInfo,
    zones: &[ZoneConfig],
) -> Option<String> {
    // Layer 2: .url protocol scheme & host inspection
    if let Some(raw_url) = url_target {
        let u = raw_url.trim().to_lowercase();
        if !u.is_empty() {
            if u.starts_with("steam://")
                || u.starts_with("com.epicgames.launcher://")
                || u.starts_with("uplay://")
                || u.starts_with("battlenet://")
                || u.starts_with("origin://")
                || u.starts_with("riotclient://")
                || u.starts_with("xbox://")
                || u.starts_with("wegame://")
            {
                if display_label.to_lowercase().contains("wallpaper") {
                    return find_zone_id(zones, "tools");
                }
                return find_zone_id(zones, "social");
            }
            if u.starts_with("vscode://")
                || u.starts_with("cursor://")
                || u.starts_with("github-windows://")
                || u.starts_with("jetbrains://")
                || u.contains("github.com")
                || u.contains("gitlab.com")
                || u.contains("localhost")
                || u.contains("127.0.0.1")
            {
                return find_zone_id(zones, "dev");
            }
            if contains_any(
                &u,
                &[
                    "shopee",
                    "tiktokshop",
                    "seller.",
                    "amazon",
                    "temu",
                    "ozon",
                    "bigseller",
                    "aliexpress",
                    "shopify",
                    "dianxiaomi",
                ],
            ) {
                return find_zone_id(zones, "ecommerce");
            }
        }
    }

    // Layer 3: Windows PE FileVersionInfo + Shortcut Target / Comment
    let company = pe.company.trim().to_lowercase();
    let product = pe.product.trim().to_lowercase();
    let desc = pe.description.trim().to_lowercase();
    let target = shortcut_target.trim().replace('/', "\\").to_lowercase();
    let comment = shortcut_comment.trim().to_lowercase();
    let prod_desc = format!("{} {}", product, desc);
    let all_meta = format!("{} {} {} {} {}", company, product, desc, comment, target);
    if all_meta.trim().is_empty() {
        return None;
    }

    // 3A. E-commerce / Fingerprint Browsers / Cross-Border ERP
    if let Some(zid) = find_zone_id(zones, "ecommerce") {
        if contains_any(
            &all_meta,
            &[
                "ziniao",
                "紫鸟",
                "superbrowser",
                "adspower",
                "hubstudio",
                "bitbrowser",
                "比特浏览器",
                "morelogin",
                "roxybrowser",
                "bigseller",
                "dianxiaomi",
                "店小秘",
                "miaoshou",
                "妙手",
                "qianniu",
                "千牛",
                "aliwangwang",
                "阿里旺旺",
                "fingerprint browser",
                "指纹浏览器",
                "跨境电商",
                "跨境浏览器",
            ],
        ) {
            return Some(zid);
        }
    }

    // 3B. Software Development / IDEs / Terminals / SSH / VMs / Databases / AI Dev
    if let Some(zid) = find_zone_id(zones, "dev") {
        let dev_company = contains_any(
            &company,
            &[
                "jetbrains",
                "github",
                "anysphere",
                "codeium",
                "docker",
                "postman",
                "apifox",
                "navicat",
                "dbeaver",
                "python software",
                "openjs",
                "vmware",
                "virtualbox",
                "hashicorp",
                "atlassian",
                "sublimetext",
                "notepad++",
                "git for windows",
                "anthropic",
                "deepseek",
                "ollama",
                "netsarang",
                "mobatek",
            ],
        );
        let dev_target = contains_any(
            &target,
            &[
                "\\jetbrains\\",
                "\\microsoft vs code\\",
                "\\git\\",
                "\\python",
                "\\nodejs\\",
                "\\docker\\",
                "\\android studio\\",
                "\\cursor\\",
                "\\trae\\",
                "\\windsurf\\",
                "\\antigravity\\",
                "xshell.exe",
                "mobaxterm",
                "putty.exe",
                "vmware.exe",
                "virtualbox.exe",
            ],
        );
        let dev_prod_desc = contains_any(
            &prod_desc,
            &[
                "visual studio",
                "code editor",
                "integrated development",
                "source code",
                "git bash",
                "terminal emulator",
                "ssh client",
                "database manager",
                "api client",
                "docker desktop",
                "virtual machine",
                "compiler",
                "debugger",
                "xshell",
                "mobaxterm",
                "开发工具",
                "代码编辑器",
                "终端",
                "数据库",
                "抓包",
                "接口调试",
                "虚拟机",
            ],
        );
        if dev_company || dev_target || dev_prod_desc {
            return Some(zid);
        }
    }

    // 3C. Creative Design / Photo / Video / 3D / CAD / Audio Production
    if let Some(zid) = find_zone_id(zones, "design") {
        let des_company = contains_any(
            &company,
            &[
                "adobe",
                "autodesk",
                "corel",
                "serif",
                "blender",
                "figma",
                "canva",
                "meitu",
                "美图",
                "wondershare",
                "万兴",
                "blackmagic",
                "maxon",
                "topaz",
                "cyberlink",
                "jianying",
                "剪映",
                "capcut",
                "upscayl",
                "vector magic",
                "ogus",
                "eagle",
                "trimble",
            ],
        );
        let des_target = contains_any(
            &target,
            &[
                "\\adobe",
                "\\autodesk",
                "acad.exe",
                "\\jianyingpro",
                "\\davinci",
                "\\blender",
                "\\figma",
                "\\upscayl",
                "\\eagle\\",
                "\\vector magic\\",
                "\\meitu\\",
                "coreldrw.exe",
                "sketchup.exe",
            ],
        );
        let des_prod_desc = contains_any(
            &prod_desc,
            &[
                "photoshop",
                "illustrator",
                "premiere",
                "after effects",
                "lightroom",
                "indesign",
                "autocad",
                "sketchup",
                "coreldraw",
                "video editor",
                "photo editor",
                "image editor",
                "image upscaler",
                "vectoriz",
                "screen recorder",
                "3d model",
                "cad ",
                "audio editor",
                "obs studio",
                "图像处理",
                "修图",
                "视频剪辑",
                "素材管理",
                "矢量",
                "录屏",
                "绘图",
                "美图",
                "出图",
            ],
        );
        if des_company || des_target || des_prod_desc {
            return Some(zid);
        }
    }

    // 3D. Games / Social Chat / Music / Entertainment
    if let Some(zid) = find_zone_id(zones, "social") {
        let soc_company = contains_any(
            &company,
            &[
                "valve",
                "riot games",
                "epic games",
                "blizzard",
                "activision",
                "ubisoft",
                "electronic arts",
                "mihoyo",
                "hoyoverse",
                "kuro games",
                "telegram",
                "discord",
                "slack",
                "spotify",
                "kugou",
                "酷狗",
                "netease cloud",
                "bilibili",
                "videolan",
                "daum",
                "leigod",
                "雷神",
                "xunyou",
                "迅游",
                "uu加速器",
                "feishu",
                "lark",
                "飞书",
                "dingtalk",
                "钉钉",
            ],
        );
        let soc_target = contains_any(
            &target,
            &[
                "\\steam\\",
                "\\steamapps\\",
                "\\epic games\\",
                "\\wegame",
                "\\riot games\\",
                "\\battle.net\\",
                "\\tencent\\qq",
                "\\tencent\\weixin",
                "\\tencent\\wechat",
                "\\telegram",
                "\\discord",
                "\\kugou",
                "\\lol",
                "\\games\\",
                "\\feishu\\",
                "\\lark\\",
                "\\dingtalk\\",
            ],
        );
        let soc_prod_desc = contains_any(
            &prod_desc,
            &[
                "steam",
                "wegame",
                "game launcher",
                "anti-cheat",
                "music player",
                "media player",
                "instant messag",
                "chat client",
                "wechat",
                "weixin",
                "tencent qq",
                "telegram",
                "feishu",
                "lark",
                "飞书",
                "钉钉",
                "企业微信",
                "游戏平台",
                "加速器",
                "音乐播放器",
                "即时通讯",
                "聊天",
                "对战平台",
            ],
        );
        if (soc_company || soc_target || soc_prod_desc) && !all_meta.contains("wallpaper") {
            return Some(zid);
        }
    }

    // 3E. System / Network Proxy / Remote Desktop / VPN / Browsers / Office / Cloud Drives / Drivers
    if let Some(zid) = find_zone_id(zones, "tools") {
        let tool_company = contains_any(
            &company,
            &[
                "google",
                "mozilla",
                "brave",
                "opera",
                "kingsoft",
                "金山",
                "wps",
                "oray",
                "向日葵",
                "todesk",
                "anydesk",
                "teamviewer",
                "rustdesk",
                "aomei",
                "傲梅",
                "diskgenius",
                "voidtools",
                "igor pavlov",
                "bandisoft",
                "rarlab",
                "nvidia",
                "logitech",
                "razer",
                "corsair",
                "intel",
                "amd",
                "youdao",
                "有道",
                "baidu",
                "quark",
                "pikpak",
                "winstep",
                "i4",
                "爱思",
                "hibit",
                "openvpn",
                "wireguard",
            ],
        );
        let tool_target = contains_any(
            &target,
            &[
                "mstsc.exe",
                "mmc.exe",
                "openvpn",
                "wireguard",
                "todesk",
                "anydesk",
                "sunlogin",
                "vncviewer",
            ],
        );
        let tool_prod_desc = contains_any(
            &prod_desc,
            &[
                "web browser",
                "remote desktop",
                "remote control",
                "proxy",
                "vpn",
                "v2ray",
                "clash",
                "office",
                "word processor",
                "pdf reader",
                "dictionary",
                "file transfer",
                "localsend",
                "partition",
                "uninstaller",
                "system cleaner",
                "archiver",
                "cloud drive",
                "graphics driver",
                "远程桌面",
                "远程控制",
                "浏览器",
                "办公",
                "词典",
                "代理",
                "网盘",
                "分区",
                "卸载",
                "压缩",
                "驱动",
                "壁纸",
                "管理控制台",
            ],
        );
        if tool_company || tool_target || tool_prod_desc {
            return Some(zid);
        }
    }

    None
}

/// 1:1 Rust port of `DesktopEngine.Classify.cs` `ClassifyFolderByContents` (Lines 57-161).
/// Inspects up to 32 top-level children (non-recursive) and returns `(optional_zone_id, top_6_child_names)`.
fn classify_folder_by_contents(
    dir_path: &Path,
    dir_name: &str,
    zones: &[ZoneConfig],
) -> (Option<String>, Vec<String>) {
    // DeskPilot's own category archive folders always stay in their designated zones
    if dir_name == "【电商表格与关键词】" {
        if let Some(zid) = find_zone_id(zones, "ecommerce") {
            return (Some(zid), Vec::new());
        }
    }
    if dir_name == "【散落图片与素材】" {
        if let Some(zid) = find_zone_id(zones, "design") {
            return (Some(zid), Vec::new());
        }
    }
    if dir_name == "【开发与抓包临时】" {
        if let Some(zid) = find_zone_id(zones, "dev") {
            return (Some(zid), Vec::new());
        }
    }
    if matches!(
        dir_name,
        "【压缩包归档】" | "【文档与表格】" | "【其他散落文件】"
    ) {
        if let Some(zid) = find_zone_id(zones, "tools") {
            return (Some(zid), Vec::new());
        }
    }

    let Ok(rd) = fs::read_dir(dir_path) else {
        return (None, Vec::new());
    };

    let mut top_children = Vec::with_capacity(6);
    let mut sample_names = Vec::with_capacity(16);
    let mut has_code_repo_marker = false;
    let mut has_browser_ext_marker = false;
    let mut file_count = 0usize;
    let mut inner_image_count = 0usize;
    let mut inner_code_count = 0usize;
    let mut inner_sheet_count = 0usize;
    let mut inner_exe_count = 0usize;
    let mut inner_doc_count = 0usize;
    let mut inner_log_count = 0usize;

    for (idx, ent) in rd.flatten().enumerate() {
        if idx >= 32 {
            break;
        }
        let p = ent.path();
        let name = ent.file_name().to_string_lossy().into_owned();
        if name.is_empty() {
            continue;
        }
        let lower = name.to_lowercase();
        if lower == "desktop.ini" || lower == "thumbs.db" || lower.starts_with("~$") {
            continue;
        }
        if top_children.len() < 6 {
            top_children.push(lower.clone());
        }
        if sample_names.len() < 16 {
            sample_names.push(lower.clone());
        }
        if lower == "manifest.json" {
            has_browser_ext_marker = true;
        }
        if matches!(
            lower.as_str(),
            ".git"
                | "cargo.toml"
                | "package.json"
                | "pyproject.toml"
                | "go.mod"
                | "pom.xml"
                | "cmakelists.txt"
                | "src"
        ) || lower.ends_with(".sln")
            || lower.ends_with(".csproj")
            || lower.ends_with(".vcxproj")
        {
            has_code_repo_marker = true;
        }
        if p.is_file() {
            file_count += 1;
            let ext = p
                .extension()
                .and_then(|s| s.to_str())
                .map(normalize_ext)
                .unwrap_or_default();
            if matches!(ext.as_str(), "exe" | "bat" | "cmd" | "msi") {
                inner_exe_count += 1;
            }
            if is_design_media_ext(&ext) {
                inner_image_count += 1;
            }
            if is_spreadsheet_ext(&ext) {
                inner_sheet_count += 1;
            }
            if is_code_config_ext(&ext) && !is_log_capture_ext(&ext) {
                inner_code_count += 1;
            }
            if is_log_capture_ext(&ext) {
                inner_log_count += 1;
            }
            if is_doc_archive_ext(&ext) {
                inner_doc_count += 1;
            }
        }
    }

    let lower_name = dir_name.to_lowercase();
    let inner_text = format!("{} {}", lower_name, sample_names.join(" "));
    let sampled_total = (inner_image_count
        + inner_code_count
        + inner_sheet_count
        + inner_exe_count
        + inner_doc_count
        + inner_log_count)
        .max(1);

    let has_ecom_signal = contains_any(
        &inner_text,
        &[
            "shopee",
            "虾皮",
            "bigseller",
            "fatkun",
            "product-downloader",
            "product-enrichment",
            "tiktok",
            "temu",
            "amazon",
            "ozon",
            "sku",
            "退货",
            "退款",
            "上架",
            "商品",
            "选品",
            "刊登",
            "订单",
            "ziniao",
            "紫鸟",
            "adspower",
            "hubstudio",
            "clothing",
            "洗图",
            "关键词",
        ],
    );

    // 1. Standalone browser extension / Ecommerce plugin folder
    if !has_code_repo_marker
        && (has_browser_ext_marker || lower_name.contains("crx") || lower_name.contains("extension"))
        && has_ecom_signal
    {
        if let Some(zid) = find_zone_id(zones, "ecommerce") {
            return (Some(zid), top_children);
        }
    }

    // 2. Real Software / Code Repository
    if has_code_repo_marker
        || inner_code_count >= 5
        || (inner_code_count >= 3 && (inner_code_count as f64 / sampled_total as f64) >= 0.20)
    {
        if !has_code_repo_marker
            && has_ecom_signal
            && contains_any(
                &lower_name,
                &["fatkun", "product-downloader", "shopee", "bigseller"],
            )
        {
            if let Some(zid) = find_zone_id(zones, "ecommerce") {
                return (Some(zid), top_children);
            }
        }
        if let Some(zid) = find_zone_id(zones, "dev") {
            return (Some(zid), top_children);
        }
    }

    // 3. Ecommerce spreadsheets / business content
    if inner_sheet_count >= 1 && (inner_sheet_count as f64 / sampled_total as f64) >= 0.35 {
        if let Some(zid) = find_zone_id(zones, "ecommerce") {
            return (Some(zid), top_children);
        }
    }
    if has_ecom_signal && inner_exe_count == 0 && !has_code_repo_marker {
        if let Some(zid) = find_zone_id(zones, "ecommerce") {
            return (Some(zid), top_children);
        }
    }

    // 4. Image / Design / Video Material Folder
    if inner_image_count >= 2 && (inner_image_count as f64 / sampled_total as f64) >= 0.45 {
        if let Some(zid) = find_zone_id(zones, "design") {
            return (Some(zid), top_children);
        }
    }

    // 5. Portable Executable / Software Directory
    if inner_exe_count >= 1 {
        if contains_any(
            &inner_text,
            &[
                "photoshop",
                "upscayl",
                "vector",
                "meitu",
                "美图",
                "出图",
                "剪映",
                "eagle",
                "psd",
            ],
        ) {
            if let Some(zid) = find_zone_id(zones, "design") {
                return (Some(zid), top_children);
            }
        }
        if contains_any(
            &inner_text,
            &["steam", "wegame", "lol", "pubg", "wechat", "qq", "kugou"],
        ) {
            if let Some(zid) = find_zone_id(zones, "social") {
                return (Some(zid), top_children);
            }
        }
        if contains_any(
            &inner_text,
            &["spectre", "bridge", "atlas", "deepseek", "python", "node", "git"],
        ) {
            if let Some(zid) = find_zone_id(zones, "dev") {
                return (Some(zid), top_children);
            }
        }
        if let Some(zid) = find_zone_id(zones, "tools") {
            return (Some(zid), top_children);
        }
    }

    // 6. Logs / Network Captures / Configs
    if inner_log_count >= 2 && (inner_log_count as f64 / sampled_total as f64) >= 0.45 {
        if let Some(zid) = find_zone_id(zones, "dev") {
            return (Some(zid), top_children);
        }
    }

    // 7. Single-image folder
    if inner_image_count >= 1 && file_count <= 3 && inner_code_count == 0 {
        if let Some(zid) = find_zone_id(zones, "design") {
            return (Some(zid), top_children);
        }
    }

    (None, top_children)
}

/// Core classification engine with injectable metadata (used both by live disk inspection and unit tests).
#[allow(clippy::too_many_arguments)]
pub fn classify_desktop_entry_with_meta(
    full_path: &str,
    file_name: &str,
    display_label: &str,
    is_dir: bool,
    zones: &[ZoneConfig],
    manual_overrides: &HashMap<String, String>,
    live_map: Option<&HashMap<String, LiveIconPlacement>>,
    url_target: Option<&str>,
    shortcut_target: &str,
    shortcut_comment: &str,
    pe: &PeVersionInfo,
    dir_hint: Option<&str>,
    extra_tokens: &[String],
) -> String {
    // Priority 0: Live SysListView32 placement (1:1 mirror of real desktop when provided)
    if let Some(map) = live_map {
        if let Some(placement) = lookup_live_placement(full_path, file_name, display_label, map) {
            if let Some(zid) = find_zone_id(zones, &placement.zone_id) {
                return zid;
            }
            return placement.zone_id.clone();
        }
    }

    // Priority 1a: ManualZoneOverrides (full path, shell::virtual\<label>, file_name, display_label, stem)
    let norm_path = full_path.trim().replace('/', "\\").to_lowercase();
    let lower_label = display_label.trim().to_lowercase();
    let lower_fname = file_name.trim().to_lowercase();
    let lower_stem = Path::new(file_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .map(|s| s.trim().to_lowercase())
        .unwrap_or_default();
    let virtual_key = if !lower_label.is_empty() {
        format!("shell::virtual\\{}", lower_label)
    } else {
        String::new()
    };

    if !manual_overrides.is_empty() {
        for cand in [
            norm_path.as_str(),
            virtual_key.as_str(),
            lower_fname.as_str(),
            lower_label.as_str(),
            lower_stem.as_str(),
        ] {
            if cand.is_empty() {
                continue;
            }
            if let Some(ov) = manual_overrides.get(cand) {
                if let Some(zid) = find_zone_id(zones, ov) {
                    return zid;
                }
                if ov.eq_ignore_ascii_case("other") {
                    return "other".to_string();
                }
            }
        }
    }

    // Priority 1b: Core native Windows system icons
    if is_core_virtual_system_icon(full_path, display_label, file_name) {
        if let Some(zid) = find_zone_id(zones, "system") {
            return zid;
        }
    }

    // Priority 2: Remote desktop / .url protocol / PE FileVersionInfo + Shortcut Target / Folder Contents
    let ext = if is_dir {
        String::new()
    } else {
        Path::new(if !file_name.trim().is_empty() {
            file_name
        } else {
            full_path
        })
        .extension()
        .and_then(|s| s.to_str())
        .map(normalize_ext)
        .unwrap_or_default()
    };

    if matches!(
        ext.as_str(),
        "rdp" | "rdg" | "vnc" | "ica" | "anydesk" | "todesk"
    ) {
        if let Some(zid) = find_zone_id(zones, "tools") {
            return zid;
        }
    }

    if let Some(hint_id) = dir_hint {
        if let Some(zid) = find_zone_id(zones, hint_id) {
            return zid;
        }
    }

    if let Some(zid) = classify_by_url_and_pe_metadata(
        display_label,
        url_target,
        shortcut_target,
        shortcut_comment,
        pe,
        zones,
    ) {
        return zid;
    }

    // Priority 3: Weighted dynamic ZoneConfig.keywords scoring across ALL auto-rule zones
    // (skips "system" and "manual_group" zones; haystack includes top_children + PE metadata + shortcut target/comment!)
    let mut extra_parts: Vec<String> = Vec::with_capacity(extra_tokens.len() + 6);
    for t in extra_tokens {
        if !t.trim().is_empty() {
            extra_parts.push(t.trim().to_lowercase());
        }
    }
    for s in [
        pe.company.as_str(),
        pe.product.as_str(),
        pe.description.as_str(),
        shortcut_comment,
        shortcut_target,
        url_target.unwrap_or(""),
    ] {
        if !s.trim().is_empty() {
            extra_parts.push(s.trim().to_lowercase());
        }
    }
    let haystack_extra = extra_parts.join(" ");

    let mut best_zone_id: Option<String> = None;
    let mut best_score = 0usize;
    for z in zones {
        if z.id.eq_ignore_ascii_case("system") || is_manual_bento_zone(z) || z.keywords.is_empty() {
            continue;
        }
        let mut score = 0usize;
        for kw in &z.keywords {
            let k = kw.trim().to_lowercase();
            if k.is_empty() {
                continue;
            }
            if (!lower_label.is_empty() && lower_label.contains(&k))
                || (!lower_fname.is_empty() && lower_fname.contains(&k))
            {
                score += 10 + k.chars().count().min(8);
            } else if !haystack_extra.is_empty() && haystack_extra.contains(&k) {
                score += 4 + k.chars().count().min(5);
            }
        }
        if score > best_score {
            best_score = score;
            best_zone_id = Some(z.id.clone());
        }
    }
    if let Some(zid) = best_zone_id {
        return zid;
    }

    // Priority 4: Built-in extension taxonomies + dynamic ZoneConfig.extensions
    if !ext.is_empty() {
        // Check configured custom zone extensions alongside built-in defaults:
        // Built-in defaults only fire if the named auto-rule zone exists, otherwise custom zones' `extensions` match cleanly.
        if is_spreadsheet_ext(&ext) {
            if let Some(zid) = find_auto_rule_zone_id(zones, "ecommerce") {
                return zid;
            }
        }
        if is_design_media_ext(&ext) {
            if let Some(zid) = find_auto_rule_zone_id(zones, "design") {
                return zid;
            }
        }
        if is_audio_ext(&ext) {
            if let Some(zid) = find_auto_rule_zone_id(zones, "social") {
                return zid;
            }
        }
        if is_code_config_ext(&ext) {
            if let Some(zid) = find_auto_rule_zone_id(zones, "dev") {
                return zid;
            }
        }
        if is_doc_archive_ext(&ext) {
            if let Some(zid) = find_auto_rule_zone_id(zones, "tools") {
                return zid;
            }
        }
        for z in zones {
            if z.id.eq_ignore_ascii_case("system")
                || is_manual_bento_zone(z)
                || z.extensions.is_empty()
            {
                continue;
            }
            if z.extensions.iter().any(|ze| normalize_ext(ze) == ext) {
                return z.id.clone();
            }
        }
    }

    // Priority 5: Fallback ("tools" -> first non-"system" auto-rule zone -> first non-"system" zone -> first zone -> "other")
    if let Some(zid) = find_auto_rule_zone_id(zones, "tools") {
        return zid;
    }
    if let Some(z) = zones
        .iter()
        .find(|z| !z.id.eq_ignore_ascii_case("system") && !is_manual_bento_zone(z))
    {
        return z.id.clone();
    }
    if let Some(z) = zones.iter().find(|z| !z.id.eq_ignore_ascii_case("system")) {
        return z.id.clone();
    }
    zones
        .first()
        .map(|z| z.id.clone())
        .unwrap_or_else(|| "other".to_string())
}

/// Unified desktop classifier with full C# `DesktopEngine.Classify.cs` cross-PC adaptive parity.
/// Automatically inspects `.lnk` targets, PE `FileVersionInfo` (`CompanyName`/`ProductName`/`FileDescription`),
/// `.url` protocol/hosts, and directory top-level contents when the item exists on disk.
pub fn classify_desktop_entry(
    full_path: &str,
    file_name: &str,
    display_label: &str,
    is_dir: bool,
    zones: &[ZoneConfig],
    manual_overrides: &HashMap<String, String>,
    live_map: Option<&HashMap<String, LiveIconPlacement>>,
) -> String {
    // Fast-path Priority 0 before any disk metadata I/O
    if let Some(map) = live_map {
        if let Some(placement) = lookup_live_placement(full_path, file_name, display_label, map) {
            if let Some(zid) = find_zone_id(zones, &placement.zone_id) {
                return zid;
            }
            return placement.zone_id.clone();
        }
    }

    let mut url_target: Option<String> = None;
    let mut lnk_meta = LnkMetadata::default();
    let mut pe_info = PeVersionInfo::default();
    let mut dir_hint: Option<String> = None;
    let mut top_children: Vec<String> = Vec::new();

    let trimmed_path = full_path.trim();
    if !trimmed_path.is_empty() && !trimmed_path.to_ascii_lowercase().starts_with("shell:") {
        let p = Path::new(trimmed_path);
        if is_dir {
            if p.is_dir() {
                let (h, ch) = classify_folder_by_contents(p, display_label, zones);
                dir_hint = h;
                top_children = ch;
            }
        } else if p.is_file() {
            let ext = p
                .extension()
                .and_then(|s| s.to_str())
                .map(normalize_ext)
                .unwrap_or_default();
            if ext == "url" {
                url_target = parse_url_file_target(trimmed_path);
            } else if ext == "lnk" {
                lnk_meta = read_lnk_metadata(p);
                if !lnk_meta.target_path.is_empty() {
                    let tp = Path::new(&lnk_meta.target_path);
                    if tp.is_file() {
                        pe_info = read_pe_version_info(tp);
                    }
                }
            } else if ext == "exe" {
                pe_info = read_pe_version_info(p);
            }
        }
    }

    classify_desktop_entry_with_meta(
        full_path,
        file_name,
        display_label,
        is_dir,
        zones,
        manual_overrides,
        None,
        url_target.as_deref(),
        &lnk_meta.target_path,
        &lnk_meta.comment,
        &pe_info,
        dir_hint.as_deref(),
        &top_children,
    )
}
