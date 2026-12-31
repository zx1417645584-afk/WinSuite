$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path -Parent $PSScriptRoot
$srcFile = Join-Path $repoRoot 'src\UI\LiquidGlassShaderEffect.cs'
$outDir = Join-Path $repoRoot 'assets\shaders'
if (-not (Test-Path $outDir)) { New-Item -ItemType Directory -Path $outDir -Force | Out-Null }

$code = [IO.File]::ReadAllText($srcFile, [Text.Encoding]::UTF8)

function Extract-Hlsl([string]$constName) {
    $pattern = 'private const string ' + $constName + ' = @"(.*?)";'
    $m = [regex]::Match($code, $pattern, [System.Text.RegularExpressions.RegexOptions]::Singleline)
    if (-not $m.Success) { throw "Could not find $constName in $srcFile" }
    return $m.Groups[1].Value.Replace('""', '"')
}

$mainHlsl = Extract-Hlsl 'HlslSource'
$zoneHlsl = Extract-Hlsl 'ZoneHlslSource'

Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class HlslOfflineCompiler {
    [DllImport("d3dcompiler_47.dll", CallingConvention = CallingConvention.StdCall)]
    private static extern int D3DCompile(
        IntPtr pSrcData, IntPtr SrcDataSize,
        [MarshalAs(UnmanagedType.LPStr)] string pSourceName,
        IntPtr pDefines, IntPtr pInclude,
        [MarshalAs(UnmanagedType.LPStr)] string pEntrypoint,
        [MarshalAs(UnmanagedType.LPStr)] string pTarget,
        uint Flags1, uint Flags2, out IntPtr ppCode, out IntPtr ppErrorMsgs);
    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    private delegate IntPtr GetBufferPointerDelegate(IntPtr thisPtr);
    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    private delegate UIntPtr GetBufferSizeDelegate(IntPtr thisPtr);
    private static byte[] ReadBlob(IntPtr blob) {
        if (blob == IntPtr.Zero) return new byte[0];
        try {
            IntPtr vt = Marshal.ReadIntPtr(blob);
            var gp = (GetBufferPointerDelegate)Marshal.GetDelegateForFunctionPointer(Marshal.ReadIntPtr(vt, 3 * IntPtr.Size), typeof(GetBufferPointerDelegate));
            var gs = (GetBufferSizeDelegate)Marshal.GetDelegateForFunctionPointer(Marshal.ReadIntPtr(vt, 4 * IntPtr.Size), typeof(GetBufferSizeDelegate));
            int sz = (int)(ulong)gs(blob);
            byte[] b = new byte[sz];
            if (sz > 0) Marshal.Copy(gp(blob), b, 0, sz);
            return b;
        } finally { Marshal.Release(blob); }
    }
    public static byte[] CompilePs20(string hlsl, string name) {
        byte[] src = Encoding.ASCII.GetBytes(hlsl);
        IntPtr pSrc = Marshal.AllocHGlobal(src.Length);
        IntPtr pCode = IntPtr.Zero, pErr = IntPtr.Zero;
        try {
            Marshal.Copy(src, 0, pSrc, src.Length);
            int hr = D3DCompile(pSrc, (IntPtr)src.Length, name, IntPtr.Zero, IntPtr.Zero, "main", "ps_2_0", 0x8000u, 0u, out pCode, out pErr);
            if (pErr != IntPtr.Zero) {
                string err = Encoding.ASCII.GetString(ReadBlob(pErr));
                if (hr != 0) throw new Exception(name + ": " + err);
            }
            if (hr != 0 || pCode == IntPtr.Zero) throw new Exception(name + ": D3DCompile hr=0x" + hr.ToString("X8"));
            byte[] res = ReadBlob(pCode);
            pCode = IntPtr.Zero;
            return res;
        } finally {
            Marshal.FreeHGlobal(pSrc);
            if (pCode != IntPtr.Zero) Marshal.Release(pCode);
        }
    }
}
"@

$mainBytes = [HlslOfflineCompiler]::CompilePs20($mainHlsl, 'LiquidGlass.hlsl')
$zoneBytes = [HlslOfflineCompiler]::CompilePs20($zoneHlsl, 'ZoneLiquidGlass.hlsl')

$mainOut = Join-Path $outDir 'liquid_glass.ps'
$zoneOut = Join-Path $outDir 'liquid_glass_zone.ps'
[IO.File]::WriteAllBytes($mainOut, $mainBytes)
[IO.File]::WriteAllBytes($zoneOut, $zoneBytes)

Write-Host ("Compiled liquid_glass.ps ({0} B) & liquid_glass_zone.ps ({1} B)" -f $mainBytes.Length, $zoneBytes.Length) -ForegroundColor Green
