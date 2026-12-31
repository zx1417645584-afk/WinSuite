include!("../win_res_embed.rs");

fn main() {
    emit_windows_exe_resources(&WinExeResourceSpec {
        bin_name: "deskpilot-setup",
        ico_rel_path: "../../assets/deskpilot.ico",
        file_description: "DeskPilot 安装向导",
        product_name: "DeskPilot 桌面空间与美化管家",
        company_name: "DeskPilot",
        internal_name: "deskpilot-setup",
        original_filename: "DeskPilot-Setup.exe",
        legal_copyright: "Copyright (C) DeskPilot",
        version_str: env!("CARGO_PKG_VERSION"),
        include_common_controls_v6: true,
    });
}
