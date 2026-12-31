include!("../win_res_embed.rs");

fn main() {
    emit_windows_exe_resources(&WinExeResourceSpec {
        bin_name: "deskpilot-console",
        ico_rel_path: "../../assets/deskpilot.ico",
        file_description: "DeskPilot 桌面空间与美化管家",
        product_name: "DeskPilot 桌面空间与美化管家",
        company_name: "DeskPilot",
        internal_name: "DeskPilot",
        original_filename: "DeskPilot.exe",
        legal_copyright: "Copyright (C) DeskPilot",
        version_str: env!("CARGO_PKG_VERSION"),
        include_common_controls_v6: false,
    });
}
