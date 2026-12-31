include!("../win_res_embed.rs");

fn main() {
    emit_windows_exe_resources(&WinExeResourceSpec {
        bin_name: "deskpilot-wallpaper",
        ico_rel_path: "../../assets/deskpilot.ico",
        file_description: "DeskPilot 动态壁纸引擎",
        product_name: "DeskPilot 桌面空间与美化管家",
        company_name: "DeskPilot",
        internal_name: "deskpilot-wallpaper",
        original_filename: "deskpilot-wallpaper.exe",
        legal_copyright: "Copyright (C) DeskPilot",
        version_str: env!("CARGO_PKG_VERSION"),
        include_common_controls_v6: false,
    });
}
