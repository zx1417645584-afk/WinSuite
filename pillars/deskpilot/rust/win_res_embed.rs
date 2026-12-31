// Pure-Rust zero-dependency Windows `.res` binary emitter for Cargo `build.rs`.
// Embeds multi-frame `RT_GROUP_ICON` + `RT_ICON`, UTF-16LE `VS_VERSION_INFO`,
// and Per-Monitor DPI Aware V2 `RT_MANIFEST` directly into MSVC PE executables
// without requiring external crates or `rc.exe`.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

pub struct WinExeResourceSpec<'a> {
    pub bin_name: &'a str,
    pub ico_rel_path: &'a str,
    pub file_description: &'a str,
    pub product_name: &'a str,
    pub company_name: &'a str,
    pub internal_name: &'a str,
    pub original_filename: &'a str,
    pub legal_copyright: &'a str,
    pub version_str: &'a str,
    pub include_common_controls_v6: bool,
}

pub fn emit_windows_exe_resources(spec: &WinExeResourceSpec<'_>) {
    if env::var("CARGO_CFG_WINDOWS").is_err() {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let ico_path = manifest_dir.join(spec.ico_rel_path);
    println!("cargo:rerun-if-changed={}", ico_path.display());
    println!("cargo:rerun-if-changed=build.rs");
    if let Some(ws_root) = manifest_dir.parent() {
        let shared = ws_root.join("win_res_embed.rs");
        if shared.is_file() {
            println!("cargo:rerun-if-changed={}", shared.display());
        }
    }

    let ico_bytes = fs::read(&ico_path)
        .unwrap_or_else(|e| panic!("Failed to read icon {}: {}", ico_path.display(), e));

    let res_bytes = build_res_blob(&ico_bytes, spec);
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let res_path = out_dir.join(format!("{}_resources.res", spec.bin_name.replace('-', "_")));
    fs::write(&res_path, &res_bytes)
        .unwrap_or_else(|e| panic!("Failed to write {}: {}", res_path.display(), e));

    // Link only into the target executable (keeps `cargo test` harnesses clean)
    println!("cargo:rustc-link-arg-bin={}={}", spec.bin_name, res_path.display());
}

fn pad4(buf: &mut Vec<u8>) {
    while (buf.len() & 3) != 0 {
        buf.push(0);
    }
}

fn push_utf16_nul(buf: &mut Vec<u8>, s: &str) -> u16 {
    let mut units = 0u16;
    for u in s.encode_utf16() {
        buf.extend_from_slice(&u.to_le_bytes());
        units += 1;
    }
    buf.extend_from_slice(&0u16.to_le_bytes());
    units + 1
}

fn push_res_entry(out: &mut Vec<u8>, res_type: u16, res_id: u16, lang_id: u16, mem_flags: u16, data: &[u8]) {
    pad4(out);
    out.extend_from_slice(&(data.len() as u32).to_le_bytes()); // DataSize
    out.extend_from_slice(&32u32.to_le_bytes()); // HeaderSize (numeric type + numeric name = 32B)
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&res_type.to_le_bytes());
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&res_id.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    out.extend_from_slice(&mem_flags.to_le_bytes()); // MemoryFlags
    out.extend_from_slice(&lang_id.to_le_bytes()); // LanguageId
    out.extend_from_slice(&0u32.to_le_bytes()); // Version
    out.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
    out.extend_from_slice(data);
    pad4(out);
}

fn parse_version_quad(v: &str) -> (u16, u16, u16, u16) {
    let mut parts = [0u16; 4];
    for (idx, seg) in v.split('.').take(4).enumerate() {
        let digits: String = seg.chars().take_while(|c| c.is_ascii_digit()).collect();
        if let Ok(n) = digits.parse::<u16>() {
            parts[idx] = n;
        }
    }
    (parts[0], parts[1], parts[2], parts[3])
}

fn build_version_node(key: &str, w_type: u16, value_len_field: u16, value_bytes: &[u8], children: &[Vec<u8>]) -> Vec<u8> {
    let mut buf = Vec::new();
    buf.extend_from_slice(&0u16.to_le_bytes()); // wLength placeholder
    buf.extend_from_slice(&value_len_field.to_le_bytes()); // wValueLength
    buf.extend_from_slice(&w_type.to_le_bytes()); // wType (0=binary, 1=text)
    let _ = push_utf16_nul(&mut buf, key);
    pad4(&mut buf);
    buf.extend_from_slice(value_bytes);
    if !children.is_empty() {
        for child in children {
            pad4(&mut buf);
            buf.extend_from_slice(child);
        }
    }
    let total_len = buf.len() as u16;
    buf[0..2].copy_from_slice(&total_len.to_le_bytes());
    buf
}

fn build_string_entry(key: &str, val: &str) -> Vec<u8> {
    let mut val_bytes = Vec::new();
    let units = push_utf16_nul(&mut val_bytes, val);
    build_version_node(key, 1, units, &val_bytes, &[])
}

fn build_version_info_blob(spec: &WinExeResourceSpec<'_>) -> Vec<u8> {
    let (maj, min, pat, bld) = parse_version_quad(spec.version_str);
    let ver_quad_str = format!("{}.{}.{}.{}", maj, min, pat, bld);

    // VS_FIXEDFILEINFO (52 bytes)
    let mut ffi = Vec::with_capacity(52);
    ffi.extend_from_slice(&0xFEEF04BDu32.to_le_bytes()); // dwSignature
    ffi.extend_from_slice(&0x00010000u32.to_le_bytes()); // dwStrucVersion
    ffi.extend_from_slice(&(((maj as u32) << 16) | (min as u32)).to_le_bytes()); // dwFileVersionMS
    ffi.extend_from_slice(&(((pat as u32) << 16) | (bld as u32)).to_le_bytes()); // dwFileVersionLS
    ffi.extend_from_slice(&(((maj as u32) << 16) | (min as u32)).to_le_bytes()); // dwProductVersionMS
    ffi.extend_from_slice(&(((pat as u32) << 16) | (bld as u32)).to_le_bytes()); // dwProductVersionLS
    ffi.extend_from_slice(&0x0000003Fu32.to_le_bytes()); // dwFileFlagsMask
    ffi.extend_from_slice(&0x00000000u32.to_le_bytes()); // dwFileFlags
    ffi.extend_from_slice(&0x00040004u32.to_le_bytes()); // dwFileOS = VOS_NT_WINDOWS32
    ffi.extend_from_slice(&0x00000001u32.to_le_bytes()); // dwFileType = VFT_APP
    ffi.extend_from_slice(&0x00000000u32.to_le_bytes()); // dwFileSubtype
    ffi.extend_from_slice(&0x00000000u32.to_le_bytes()); // dwFileDateMS
    ffi.extend_from_slice(&0x00000000u32.to_le_bytes()); // dwFileDateLS

    let string_entries = vec![
        build_string_entry("CompanyName", spec.company_name),
        build_string_entry("FileDescription", spec.file_description),
        build_string_entry("FileVersion", &ver_quad_str),
        build_string_entry("InternalName", spec.internal_name),
        build_string_entry("LegalCopyright", spec.legal_copyright),
        build_string_entry("OriginalFilename", spec.original_filename),
        build_string_entry("ProductName", spec.product_name),
        build_string_entry("ProductVersion", &ver_quad_str),
    ];

    // 000004b0 = Language Neutral + Unicode (works across zh-CN, en-US, and all Windows locales)
    let string_table = build_version_node("000004b0", 1, 0, &[], &string_entries);
    let string_file_info = build_version_node("StringFileInfo", 1, 0, &[], &[string_table]);

    let translation_val: [u8; 4] = [0x00, 0x00, 0xB0, 0x04]; // Lang=0x0000, CodePage=0x04B0 (1200)
    let var_node = build_version_node("Translation", 0, 4, &translation_val, &[]);
    let var_file_info = build_version_node("VarFileInfo", 1, 0, &[], &[var_node]);

    build_version_node(
        "VS_VERSION_INFO",
        0,
        ffi.len() as u16,
        &ffi,
        &[string_file_info, var_file_info],
    )
}

fn build_manifest_xml(spec: &WinExeResourceSpec<'_>) -> Vec<u8> {
    let comctl = if spec.include_common_controls_v6 {
        r#"  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
"#
    } else {
        ""
    };
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}}"/>
      <supportedOS Id="{{1f676c76-80e1-4239-95bb-83d0f6d0da78}}"/>
    </application>
  </compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2, PerMonitor</dpiAwareness>
    </windowsSettings>
  </application>
{}</assembly>
"#,
        comctl
    );
    xml.into_bytes()
}

fn build_res_blob(ico: &[u8], spec: &WinExeResourceSpec<'_>) -> Vec<u8> {
    assert!(ico.len() >= 6, "Invalid .ico header");
    let ico_type = u16::from_le_bytes([ico[2], ico[3]]);
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    assert_eq!(ico_type, 1, "Expected ICO type = 1");
    assert!(count > 0 && ico.len() >= 6 + count * 16, "Truncated .ico directory");

    let mut out = Vec::with_capacity(ico.len() + 4096);

    // 32-byte empty 32-bit RES header required by Windows cvtres / link.exe
    out.extend_from_slice(&0u32.to_le_bytes()); // DataSize = 0
    out.extend_from_slice(&32u32.to_le_bytes()); // HeaderSize = 32
    out.extend_from_slice(&[0xFF, 0xFF, 0x00, 0x00]); // Type = 0
    out.extend_from_slice(&[0xFF, 0xFF, 0x00, 0x00]); // Name = 0
    out.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    out.extend_from_slice(&0u16.to_le_bytes()); // MemoryFlags
    out.extend_from_slice(&0u16.to_le_bytes()); // LanguageId
    out.extend_from_slice(&0u32.to_le_bytes()); // Version
    out.extend_from_slice(&0u32.to_le_bytes()); // Characteristics

    let mut grp = Vec::with_capacity(6 + count * 14);
    grp.extend_from_slice(&0u16.to_le_bytes()); // idReserved
    grp.extend_from_slice(&1u16.to_le_bytes()); // idType = 1 (icon)
    grp.extend_from_slice(&(count as u16).to_le_bytes()); // idCount

    const RT_ICON: u16 = 3;
    const RT_GROUP_ICON: u16 = 14;
    const RT_VERSION: u16 = 16;
    const RT_MANIFEST: u16 = 24;
    const LANG_NEUTRAL: u16 = 0x0000;

    for i in 0..count {
        let off = 6 + i * 16;
        let width = ico[off];
        let height = ico[off + 1];
        let color_count = ico[off + 2];
        let reserved = ico[off + 3];
        let mut planes = u16::from_le_bytes([ico[off + 4], ico[off + 5]]);
        let mut bpp = u16::from_le_bytes([ico[off + 6], ico[off + 7]]);
        if planes == 0 {
            planes = 1;
        }
        if bpp == 0 {
            bpp = 32;
        }
        let bytes_in_res = u32::from_le_bytes([ico[off + 8], ico[off + 9], ico[off + 10], ico[off + 11]]) as usize;
        let image_off = u32::from_le_bytes([ico[off + 12], ico[off + 13], ico[off + 14], ico[off + 15]]) as usize;
        assert!(
            image_off.saturating_add(bytes_in_res) <= ico.len(),
            "ICO frame #{} out of bounds",
            i + 1
        );

        let icon_id = (i + 1) as u16;
        push_res_entry(&mut out, RT_ICON, icon_id, LANG_NEUTRAL, 0x1010, &ico[image_off..image_off + bytes_in_res]);

        grp.push(width);
        grp.push(height);
        grp.push(color_count);
        grp.push(reserved);
        grp.extend_from_slice(&planes.to_le_bytes());
        grp.extend_from_slice(&bpp.to_le_bytes());
        grp.extend_from_slice(&(bytes_in_res as u32).to_le_bytes());
        grp.extend_from_slice(&icon_id.to_le_bytes());
    }

    // Group icon ID = 1 (primary executable icon for Explorer, Task Manager & Taskbar)
    push_res_entry(&mut out, RT_GROUP_ICON, 1, LANG_NEUTRAL, 0x1030, &grp);

    // VS_VERSION_INFO ID = 1 (Task Manager display name, FileDescription, ProductName)
    let ver_blob = build_version_info_blob(spec);
    push_res_entry(&mut out, RT_VERSION, 1, LANG_NEUTRAL, 0x0030, &ver_blob);

    // Application manifest ID = 1 (Per-Monitor DPI V2 + Common Controls v6)
    let manifest_blob = build_manifest_xml(spec);
    push_res_entry(&mut out, RT_MANIFEST, 1, LANG_NEUTRAL, 0x0030, &manifest_blob);

    let _ = Path::new("");
    out
}
