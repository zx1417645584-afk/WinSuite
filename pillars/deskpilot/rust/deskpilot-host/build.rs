include!("../win_res_embed.rs");

fn main() {
    emit_windows_exe_resources(&WinExeResourceSpec {
        bin_name: "deskpilot-host",
        ico_rel_path: "../../assets/deskpilot.ico",
        file_description: "DeskPilot 后台常驻宿主",
        product_name: "DeskPilot 桌面空间与美化管家",
        company_name: "DeskPilot",
        internal_name: "deskpilot-host",
        original_filename: "deskpilot-host.exe",
        legal_copyright: "Copyright (C) DeskPilot",
        version_str: env!("CARGO_PKG_VERSION"),
        include_common_controls_v6: false,
    });

    println!("cargo:rustc-link-lib=delayimp");
    for dll in [
        "d3d11.dll",
        "dcomp.dll",
        "d2d1.dll",
        "dwrite.dll",
        "dwmapi.dll",
        "winhttp.dll",
        "crypt32.dll",
        "WINMM.dll",
        "IMM32.dll",
        "oleaut32.dll",
    ] {
        println!("cargo:rustc-link-arg-bin=deskpilot-host=/DELAYLOAD:{dll}");
    }
}
