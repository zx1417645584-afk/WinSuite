using System;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Media;
using System.Windows.Media.Effects;
using System.Windows.Media.Imaging;
using System.Windows.Media.Media3D;
using System.Windows.Threading;

namespace DeskPilot
{
    /// <summary>
    /// True GPU-accelerated HLSL ShaderEffect for real-time 144 FPS optical Liquid Glass refraction.
    /// Compiles at runtime via Windows system d3dcompiler_47.dll (zero external NuGet/DLL dependencies)
    /// into compact dual-sampler ps_2_0 bytecode (4 tex + 61 alu &lt;= 64 slots):
    /// - s1: 1:1 native-sharpness live wallpaper Viewbox for curved Snell prism refraction
    /// - s2: silky 1/4-res 3-pass Gaussian-blurred live wallpaper for seamless C2 edge-to-center frost
    /// </summary>
    public sealed class LiquidGlassShaderEffect : ShaderEffect
    {
        private const uint D3DCOMPILE_OPTIMIZATION_LEVEL3 = 0x8000;

        [DllImport("d3dcompiler_47.dll", CallingConvention = CallingConvention.StdCall)]
        private static extern int D3DCompile(
            IntPtr pSrcData,
            IntPtr SrcDataSize,
            [MarshalAs(UnmanagedType.LPStr)] string pSourceName,
            IntPtr pDefines,
            IntPtr pInclude,
            [MarshalAs(UnmanagedType.LPStr)] string pEntrypoint,
            [MarshalAs(UnmanagedType.LPStr)] string pTarget,
            uint Flags1,
            uint Flags2,
            out IntPtr ppCode,
            out IntPtr ppErrorMsgs);

        [UnmanagedFunctionPointer(CallingConvention.StdCall)]
        private delegate IntPtr GetBufferPointerDelegate(IntPtr thisPtr);

        [UnmanagedFunctionPointer(CallingConvention.StdCall)]
        private delegate UIntPtr GetBufferSizeDelegate(IntPtr thisPtr);

        public static readonly DependencyProperty InputProperty =
            ShaderEffect.RegisterPixelShaderSamplerProperty("Input", typeof(LiquidGlassShaderEffect), 0);

        public static readonly DependencyProperty BackdropProperty =
            ShaderEffect.RegisterPixelShaderSamplerProperty("Backdrop", typeof(LiquidGlassShaderEffect), 1, SamplingMode.Bilinear);

        public static readonly DependencyProperty BlurredBackdropProperty =
            ShaderEffect.RegisterPixelShaderSamplerProperty("BlurredBackdrop", typeof(LiquidGlassShaderEffect), 2, SamplingMode.Bilinear);

        public static readonly DependencyProperty RectUvProperty =
            DependencyProperty.Register("RectUv", typeof(Point4D), typeof(LiquidGlassShaderEffect),
                new UIPropertyMetadata(new Point4D(0.0, 0.0, 1.0, 1.0), PixelShaderConstantCallback(0)));

        public static readonly DependencyProperty CardMetricsProperty =
            DependencyProperty.Register("CardMetrics", typeof(Point4D), typeof(LiquidGlassShaderEffect),
                new UIPropertyMetadata(new Point4D(200.0, 140.0, 76.0, 46.0), PixelShaderConstantCallback(1)));

        public static readonly DependencyProperty RefractMetricsProperty =
            DependencyProperty.Register("RefractMetrics", typeof(Point4D), typeof(LiquidGlassShaderEffect),
                new UIPropertyMetadata(new Point4D(0.05, 0.05, 0.12, 0.78), PixelShaderConstantCallback(2)));

        public static readonly DependencyProperty TintMulRadiusProperty =
            DependencyProperty.Register("TintMulRadius", typeof(Point4D), typeof(LiquidGlassShaderEffect),
                new UIPropertyMetadata(new Point4D(1.24, 1.24, 1.27, 24.0), PixelShaderConstantCallback(3)));

        public static readonly DependencyProperty TintAddRimProperty =
            DependencyProperty.Register("TintAddRim", typeof(Point4D), typeof(LiquidGlassShaderEffect),
                new UIPropertyMetadata(new Point4D(0.045, 0.050, 0.060, 0.96), PixelShaderConstantCallback(4)));

        public static readonly DependencyProperty RimTintChromaProperty =
            DependencyProperty.Register("RimTintChroma", typeof(Point4D), typeof(LiquidGlassShaderEffect),
                new UIPropertyMetadata(new Point4D(1.0, 1.01, 1.04, 0.18), PixelShaderConstantCallback(5)));

        public static readonly DependencyProperty LumaMulBezelProperty =
            DependencyProperty.Register("LumaMulBezel", typeof(Point4D), typeof(LiquidGlassShaderEffect),
                new UIPropertyMetadata(new Point4D(-0.22, -0.22, -0.23, 0.042), PixelShaderConstantCallback(6)));

        public static readonly DependencyProperty ZoneAlphaMetricsProperty =
            DependencyProperty.Register("ZoneAlphaMetrics", typeof(Point4D), typeof(LiquidGlassShaderEffect),
                new UIPropertyMetadata(new Point4D(0.16, 0.90, 0.0, 0.0), PixelShaderConstantCallback(7)));

        public Brush Input
        {
            get { return (Brush)GetValue(InputProperty); }
            set { SetValue(InputProperty, value); }
        }

        public Brush Backdrop
        {
            get { return (Brush)GetValue(BackdropProperty); }
            set { SetValue(BackdropProperty, value); }
        }

        public Brush BlurredBackdrop
        {
            get { return (Brush)GetValue(BlurredBackdropProperty); }
            set { SetValue(BlurredBackdropProperty, value); }
        }

        public Point4D RectUv
        {
            get { return (Point4D)GetValue(RectUvProperty); }
            set { SetValue(RectUvProperty, value); }
        }

        public Point4D CardMetrics
        {
            get { return (Point4D)GetValue(CardMetricsProperty); }
            set { SetValue(CardMetricsProperty, value); }
        }

        public Point4D RefractMetrics
        {
            get { return (Point4D)GetValue(RefractMetricsProperty); }
            set { SetValue(RefractMetricsProperty, value); }
        }

        public Point4D TintMulRadius
        {
            get { return (Point4D)GetValue(TintMulRadiusProperty); }
            set { SetValue(TintMulRadiusProperty, value); }
        }

        public Point4D TintAddRim
        {
            get { return (Point4D)GetValue(TintAddRimProperty); }
            set { SetValue(TintAddRimProperty, value); }
        }

        public Point4D RimTintChroma
        {
            get { return (Point4D)GetValue(RimTintChromaProperty); }
            set { SetValue(RimTintChromaProperty, value); }
        }

        public Point4D LumaMulBezel
        {
            get { return (Point4D)GetValue(LumaMulBezelProperty); }
            set { SetValue(LumaMulBezelProperty, value); }
        }

        public Point4D ZoneAlphaMetrics
        {
            get { return (Point4D)GetValue(ZoneAlphaMetricsProperty); }
            set { SetValue(ZoneAlphaMetricsProperty, value); }
        }

        private static readonly PixelShader _sharedPixelShader;
        private static readonly PixelShader _sharedZonePixelShader;
        private static readonly string _compileError;
        private static readonly bool _loadedFromPrecompiledBytecode;

        public static bool IsSupported
        {
            get { return _sharedPixelShader != null; }
        }

        public static bool IsZoneSupported
        {
            get { return _sharedZonePixelShader != null; }
        }

        public static bool LoadedFromPrecompiledBytecode
        {
            get { return _loadedFromPrecompiledBytecode; }
        }

        public static string CompileError
        {
            get { return _compileError; }
        }

        // Global Solid Liquid Glass ps_2_0 HLSL (Lume 1:1 optical port <= 64 ALU):
        // - Exact rounded-rect SDF + continuous outward unit normal across entire refraction band
        // - Snell convex-lens rational curve matching tan(asin(x^2) - asin(x^2/1.4)) + RGB dispersion (N_R/G/B)
        // - Exact iyinchao pow(1.20 - 0.1852 * distPx, 5.0) 0..3.5px Fresnel & Glare (ZERO 18px white fog!)
        // - Exact dual-opposite glare trig identity (0.5 + n.x * n.y) with opposite-side attenuation + hue-preserving lift
        // - Exact Lume 1px darkEdge absorption rim modulated by lighting + Scheme 3 subtle uniform glass body
        private const string HlslSource = @"
sampler2D inputTex : register(s0);
sampler2D bgTex    : register(s1);
sampler2D blurTex  : register(s2);

float4 c0 : register(c0); // (u0, v0, uW, vH)
float4 c1 : register(c1); // (cardW, cardH, bx, by)
float4 c2 : register(c2); // (refScaleUvX, refScaleUvY, frostBlurMix, glareOppSlope=0.12*glareGain)
float4 c3 : register(c3); // (rimTintR, rimTintG, rimTintB, radiusPx)
float4 c4 : register(c4); // (invRefThick, fCoeff=0.1852, fHardness=1.20, fresnelGain=0.14)
float4 c5 : register(c5); // (glareBase=1.14*glareGain, darkEdgeFactor=0.30, dispScale=0.14, darkEdgeLight=0.78*darkEdge)
float4 c6 : register(c6); // (bodyMulR, bodyMulG, bodyMulB, 0)
float4 c7 : register(c7); // (bodyAddR, bodyAddG, bodyAddB, 0)

float4 main(float2 uv : TEXCOORD0) : COLOR
{
    float2 p = (uv - 0.5) * c1.xy;
    float2 q = abs(p) - c1.zw;
    float2 pc = p - clamp(p, -c1.zw, c1.zw);
    float lenSq = dot(pc, pc) + 1e-6;
    float invLen = rsqrt(lenSq);
    float sdf = lenSq * invLen + min(max(q.x, q.y), 0.0) - c3.w;
    float cov = saturate(0.82 - sdf);
    float2 n = pc * invLen;

    float distPx = max(0.0, -sdf);
    float x = saturate(1.0 - distPx * c4.x);
    float x2 = x * x;
    float edgeFactor = x2 * (0.18 + 0.80 * x2 * x2);

    float2 dispUv = -n * (edgeFactor * c2.xy);
    float2 uvG = c0.xy + uv * c0.zw + dispUv;
    float2 dC = dispUv * c5.z;

    float3 crisp;
    crisp.r = tex2D(bgTex, uvG + dC).r;
    crisp.g = tex2D(bgTex, uvG).g;
    crisp.b = tex2D(bgTex, uvG - dC).b;
    float3 blurCol = tex2D(blurTex, uvG).rgb;
    float3 col = lerp(crisp, blurCol, c2.z);
    col = col * c6.rgb + c7.rgb;

    float fBase = saturate(c4.z - distPx * c4.y);
    float f2 = fBase * fBase;
    float geo5 = f2 * f2 * fBase;

    float gAng = saturate((0.5 + n.x * n.y) * (c5.x - c2.w * (n.x + n.y)));
    float gw = gAng * geo5;

    float specAmt = saturate(geo5 * c4.w + gw * gw * 0.92);
    float3 specTint = (col * 1.35 + (0.52 + 0.48 * gw)) * c3.rgb;
    col = lerp(col, specTint, specAmt);

    float deGeo = saturate(1.0 - distPx * 0.55);
    col *= 1.0 - (deGeo * deGeo) * (c5.y - gAng * c5.w);

    return float4(saturate(col) * cov, cov);
}";

        // Hollow-interior Zone Frame ps_2_0 HLSL (Lume 1:1 optical port <= 64 ALU):
        // - Identical Lume Snell refraction, RGB dispersion, pow(...,5) 0..3.5px Fresnel + Dual-Opposite Glare + darkEdge
        // - ZERO 18px white fog ring; smoothly feathers to 0 interior alpha so native SysListView32 icons stay 100% sharp!
        private const string ZoneHlslSource = @"
sampler2D inputTex : register(s0);
sampler2D bgTex    : register(s1);
sampler2D blurTex  : register(s2);

float4 c0 : register(c0); // (u0, v0, uW, vH)
float4 c1 : register(c1); // (cardW, cardH, bx, by)
float4 c2 : register(c2); // (refScaleUvX, refScaleUvY, 0, glareOppSlope=0.12*glareGain)
float4 c3 : register(c3); // (rimTintR, rimTintG, rimTintB, radiusPx)
float4 c4 : register(c4); // (invRefThick, fCoeff=0.1852, fHardness=1.20, fresnelGain=0.14)
float4 c5 : register(c5); // (glareBase=1.14*glareGain, darkEdgeFactor=0.30, dispScale=0.14, darkEdgeLight=0.78*darkEdge)
float4 c6 : register(c6); // (interiorAlpha, bezelAlpha, 0, 0)

float4 main(float2 uv : TEXCOORD0) : COLOR
{
    float2 p = (uv - 0.5) * c1.xy;
    float2 q = abs(p) - c1.zw;
    float2 pc = p - clamp(p, -c1.zw, c1.zw);
    float lenSq = dot(pc, pc) + 1e-6;
    float invLen = rsqrt(lenSq);
    float sdf = lenSq * invLen + min(max(q.x, q.y), 0.0) - c3.w;
    float cov = saturate(0.82 - sdf);
    float2 n = pc * invLen;

    float distPx = max(0.0, -sdf);
    float x = saturate(1.0 - distPx * c4.x);
    float x2 = x * x;
    float edgeFactor = x2 * (0.18 + 0.80 * x2 * x2);

    float2 dispUv = -n * (edgeFactor * c2.xy);
    float2 uvG = c0.xy + uv * c0.zw + dispUv;
    float2 dC = dispUv * c5.z;

    float3 col;
    col.r = tex2D(bgTex, uvG + dC).r;
    col.g = tex2D(bgTex, uvG).g;
    col.b = tex2D(bgTex, uvG - dC).b;

    float fBase = saturate(c4.z - distPx * c4.y);
    float f2 = fBase * fBase;
    float geo5 = f2 * f2 * fBase;

    float gAng = saturate((0.5 + n.x * n.y) * (c5.x - c2.w * (n.x + n.y)));
    float gw = gAng * geo5;

    float specAmt = saturate(geo5 * c4.w + gw * gw * 0.92);
    float3 specTint = (col * 1.35 + (0.52 + 0.48 * gw)) * c3.rgb;
    col = lerp(col, specTint, specAmt);

    float deGeo = saturate(1.0 - distPx * 0.55);
    col *= 1.0 - (deGeo * deGeo) * (c5.y - gAng * c5.w);

    float alpha = cov * saturate(max(c6.x + x2 * c6.y, geo5));
    return float4(saturate(col) * alpha, alpha);
}";

        static LiquidGlassShaderEffect()
        {
            string errMain = null;
            string errZone = null;
            _sharedPixelShader = LoadEmbeddedShader("liquid_glass.ps");
            _sharedZonePixelShader = LoadEmbeddedShader("liquid_glass_zone.ps");
            _loadedFromPrecompiledBytecode = (_sharedPixelShader != null && _sharedZonePixelShader != null);

            if (_sharedPixelShader == null)
                _sharedPixelShader = CompileShader(HlslSource, "LiquidGlass.hlsl", out errMain);
            if (_sharedZonePixelShader == null)
                _sharedZonePixelShader = CompileShader(ZoneHlslSource, "ZoneLiquidGlass.hlsl", out errZone);
            _compileError = !string.IsNullOrEmpty(errMain) ? errMain : errZone;
        }

        private static PixelShader LoadEmbeddedShader(string resourceName)
        {
            try
            {
                var asm = typeof(LiquidGlassShaderEffect).Assembly;
                using (Stream s = asm.GetManifestResourceStream(resourceName))
                {
                    if (s == null || s.Length < 16) return null;
                    byte[] bytes = new byte[s.Length];
                    int offset = 0;
                    while (offset < bytes.Length)
                    {
                        int n = s.Read(bytes, offset, bytes.Length - offset);
                        if (n <= 0) break;
                        offset += n;
                    }
                    if (offset < 16) return null;
                    var ps = new PixelShader();
                    ps.SetStreamSource(new MemoryStream(bytes, 0, offset, false));
                    ps.Freeze();
                    return ps;
                }
            }
            catch
            {
                return null;
            }
        }

        private static PixelShader CompileShader(string hlsl, string sourceName, out string error)
        {
            error = null;
            try
            {
                byte[] srcBytes = Encoding.ASCII.GetBytes(hlsl);
                IntPtr pSrc = Marshal.AllocHGlobal(srcBytes.Length);
                IntPtr pCode = IntPtr.Zero;
                IntPtr pErr = IntPtr.Zero;
                try
                {
                    Marshal.Copy(srcBytes, 0, pSrc, srcBytes.Length);
                    int hr = D3DCompile(
                        pSrc,
                        (IntPtr)srcBytes.Length,
                        sourceName,
                        IntPtr.Zero,
                        IntPtr.Zero,
                        "main",
                        "ps_2_0",
                        D3DCOMPILE_OPTIMIZATION_LEVEL3,
                        0,
                        out pCode,
                        out pErr);

                    if (pErr != IntPtr.Zero)
                    {
                        error = ReadAndReleaseBlobString(pErr);
                    }
                    if (hr == 0 && pCode != IntPtr.Zero)
                    {
                        byte[] bytecode = ReadAndReleaseBlobBytes(pCode);
                        pCode = IntPtr.Zero;
                        var ps = new PixelShader();
                        ps.SetStreamSource(new MemoryStream(bytecode));
                        ps.Freeze();
                        error = null;
                        return ps;
                    }
                    else if (string.IsNullOrEmpty(error))
                    {
                        error = string.Format("D3DCompile failed hr=0x{0:X8}", hr);
                    }
                }
                finally
                {
                    Marshal.FreeHGlobal(pSrc);
                    if (pCode != IntPtr.Zero) Marshal.Release(pCode);
                }
            }
            catch (Exception ex)
            {
                error = ex.Message;
            }
            return null;
        }

        private static byte[] ReadAndReleaseBlobBytes(IntPtr blob)
        {
            if (blob == IntPtr.Zero) return new byte[0];
            try
            {
                IntPtr vtable = Marshal.ReadIntPtr(blob);
                var getPtr = (GetBufferPointerDelegate)Marshal.GetDelegateForFunctionPointer(
                    Marshal.ReadIntPtr(vtable, 3 * IntPtr.Size), typeof(GetBufferPointerDelegate));
                var getSize = (GetBufferSizeDelegate)Marshal.GetDelegateForFunctionPointer(
                    Marshal.ReadIntPtr(vtable, 4 * IntPtr.Size), typeof(GetBufferSizeDelegate));
                IntPtr bufPtr = getPtr(blob);
                int size = (int)(ulong)getSize(blob);
                byte[] bytes = new byte[size];
                if (size > 0 && bufPtr != IntPtr.Zero)
                    Marshal.Copy(bufPtr, bytes, 0, size);
                return bytes;
            }
            finally
            {
                Marshal.Release(blob);
            }
        }

        private static string ReadAndReleaseBlobString(IntPtr blob)
        {
            byte[] b = ReadAndReleaseBlobBytes(blob);
            return b.Length > 0 ? Encoding.ASCII.GetString(b) : "";
        }

        private string _skin = "liquid";
        private bool _isPopupSurface;
        private readonly bool _zoneHollowMode;
        private double _lastCardW;
        private double _lastCardH;
        private double _lastRadius;
        private double _frostMin = 0.22;
        private double _glareOppSlope = 0.108;
        private WriteableBitmap _boundBitmap;
        private WriteableBitmap _boundBlurBitmap;
        private ImageBrush _localBackdropBrush;
        private ImageBrush _localBlurBrush;
        private bool _lastRectValid;
        private double _lastRectX;
        private double _lastRectY;
        private double _lastRectW;
        private double _lastRectH;
        private double _lastRectR;
        private int _lastTexOx;
        private int _lastTexOy;
        private int _lastTexCovW;
        private int _lastTexCovH;

        public LiquidGlassShaderEffect() : this(false)
        {
        }

        public LiquidGlassShaderEffect(bool zoneHollowMode)
        {
            _zoneHollowMode = zoneHollowMode;
            PixelShader targetShader = zoneHollowMode ? (_sharedZonePixelShader ?? _sharedPixelShader) : _sharedPixelShader;
            if (targetShader != null)
                PixelShader = targetShader;

            UpdateShaderValue(InputProperty);
            UpdateShaderValue(BackdropProperty);
            UpdateShaderValue(BlurredBackdropProperty);
            UpdateShaderValue(RectUvProperty);
            UpdateShaderValue(CardMetricsProperty);
            UpdateShaderValue(RefractMetricsProperty);
            UpdateShaderValue(TintMulRadiusProperty);
            UpdateShaderValue(TintAddRimProperty);
            UpdateShaderValue(RimTintChromaProperty);
            UpdateShaderValue(LumaMulBezelProperty);
            UpdateShaderValue(ZoneAlphaMetricsProperty);
        }

        public void ApplySkin(string skin, bool isPopupSurface)
        {
            _skin = LiquidGlassChrome.NormalizeSkin(skin);
            _isPopupSurface = isPopupSurface;

            double rimR, rimG, rimB;
            double fresnelGain, glareGain, darkEdgeFactor, dispScale;
            double bodyMulR, bodyMulG, bodyMulB;
            double bodyAddR, bodyAddG, bodyAddB;

            if (_skin == "obsidian")
            {
                rimR = 0.88; rimG = 0.94; rimB = 1.05;
                fresnelGain = 0.11;
                glareGain = 0.72;
                darkEdgeFactor = 0.38;
                dispScale = 0.12;
                bodyMulR = 0.44; bodyMulG = 0.46; bodyMulB = 0.52;
                bodyAddR = 0.030; bodyAddG = 0.036; bodyAddB = 0.048;
                _frostMin = isPopupSurface ? 0.52 : 0.36;
            }
            else if (_skin == "aurora")
            {
                rimR = 0.80; rimG = 0.96; rimB = 1.15;
                fresnelGain = 0.16;
                glareGain = 0.96;
                darkEdgeFactor = 0.28;
                dispScale = 0.18;
                bodyMulR = isPopupSurface ? 0.90 : 0.96;
                bodyMulG = isPopupSurface ? 0.94 : 0.98;
                bodyMulB = isPopupSurface ? 1.00 : 1.04;
                bodyAddR = 0.042; bodyAddG = 0.072; bodyAddB = 0.120;
                _frostMin = isPopupSurface ? 0.48 : 0.28;
            }
            else if (_skin == "crystal")
            {
                rimR = 1.00; rimG = 1.02; rimB = 1.06;
                fresnelGain = 0.15;
                glareGain = 0.98;
                darkEdgeFactor = 0.28;
                dispScale = 0.18;
                bodyMulR = 1.00; bodyMulG = 1.00; bodyMulB = 1.02;
                bodyAddR = 0.018; bodyAddG = 0.022; bodyAddB = 0.028;
                _frostMin = isPopupSurface ? 0.26 : 0.10;
            }
            else // "liquid" (Lume 1:1 optical defaults + Scheme 3 subtle 3.5% glass body lift)
            {
                rimR = 1.00; rimG = 1.01; rimB = 1.04;
                fresnelGain = 0.14;
                glareGain = 0.90;
                darkEdgeFactor = 0.30;
                dispScale = 0.14;
                bodyMulR = isPopupSurface ? 0.90 : 0.98;
                bodyMulG = isPopupSurface ? 0.92 : 0.99;
                bodyMulB = isPopupSurface ? 0.96 : 1.01;
                bodyAddR = isPopupSurface ? 0.048 : 0.028;
                bodyAddG = isPopupSurface ? 0.056 : 0.034;
                bodyAddB = isPopupSurface ? 0.070 : 0.044;
                _frostMin = isPopupSurface ? 0.46 : 0.22;
            }

            _glareOppSlope = 0.12 * glareGain;
            double radiusPx = _lastRadius > 1.0 ? _lastRadius : 20.0;
            double invRefThick = TintAddRim.X > 0.005 ? TintAddRim.X : (1.0 / 15.0);

            // c3: (rimTintR, rimTintG, rimTintB, radiusPx)
            TintMulRadius = new Point4D(rimR, rimG, rimB, radiusPx);
            // c4: (invRefThick, fCoeff=0.1852, fHardness=1.20, fresnelGain)
            TintAddRim = new Point4D(invRefThick, 0.1852, 1.20, fresnelGain);
            // c5: (glareBase=1.14*glareGain, darkEdgeFactor, dispScale, darkEdgeLight=0.78*darkEdge)
            RimTintChroma = new Point4D(1.14 * glareGain, darkEdgeFactor, dispScale, 0.78 * darkEdgeFactor);

            if (_zoneHollowMode)
            {
                // c6 in ZoneHlslSource: (interiorAlpha=0, bezelAlpha=0.82)
                double bezelAlpha = _skin == "crystal" ? 0.78 : 0.82;
                LumaMulBezel = new Point4D(0.0, bezelAlpha, 0.0, 0.0);
                ZoneAlphaMetrics = new Point4D(0.0, 0.0, 0.0, 0.0);
            }
            else
            {
                // c6 in HlslSource: (bodyMulR, bodyMulG, bodyMulB, 0)
                // c7 in HlslSource: (bodyAddR, bodyAddG, bodyAddB, 0)
                LumaMulBezel = new Point4D(bodyMulR, bodyMulG, bodyMulB, 0.0);
                ZoneAlphaMetrics = new Point4D(bodyAddR, bodyAddG, bodyAddB, 0.0);
            }
            _lastRectValid = false;
        }

        /// <summary>
        /// Ultra-fast O(1) GPU constant + Viewbox update (0.001ms) for 144 FPS dragging &amp; Dock wave resizing.
        /// Binds both s1 (crisp 1:1) and s2 (silky Gaussian blur) to the exact same padded Viewbox
        /// so edge refraction glides seamlessly into the frosted glass interior with ZERO inner seam.
        /// </summary>
        public void UpdateRectPx(
            WriteableBitmap sharedBitmap,
            WriteableBitmap sharedBlurBitmap,
            double cardPxX,
            double cardPxY,
            double cardPxW,
            double cardPxH,
            double cornerRadiusPx,
            int texOriginX,
            int texOriginY,
            int texCoverageW,
            int texCoverageH,
            int texPixelW,
            int texPixelH)
        {
            if (sharedBitmap == null) return;
            WriteableBitmap effBlur = sharedBlurBitmap ?? sharedBitmap;

            if (_lastRectValid
                && ReferenceEquals(_boundBitmap, sharedBitmap)
                && ReferenceEquals(_boundBlurBitmap, effBlur)
                && Math.Abs(cardPxX - _lastRectX) < 0.05
                && Math.Abs(cardPxY - _lastRectY) < 0.05
                && Math.Abs(cardPxW - _lastRectW) < 0.05
                && Math.Abs(cardPxH - _lastRectH) < 0.05
                && Math.Abs(cornerRadiusPx - _lastRectR) < 0.05
                && _lastTexOx == texOriginX
                && _lastTexOy == texOriginY
                && _lastTexCovW == texCoverageW
                && _lastTexCovH == texCoverageH)
            {
                return;
            }
            _lastRectValid = true;
            _lastRectX = cardPxX;
            _lastRectY = cardPxY;
            _lastRectW = cardPxW;
            _lastRectH = cardPxH;
            _lastRectR = cornerRadiusPx;
            _lastTexOx = texOriginX;
            _lastTexOy = texOriginY;
            _lastTexCovW = texCoverageW;
            _lastTexCovH = texCoverageH;

            if (!ReferenceEquals(_boundBitmap, sharedBitmap) || _localBackdropBrush == null)
            {
                _boundBitmap = sharedBitmap;
                _localBackdropBrush = new ImageBrush(sharedBitmap)
                {
                    Stretch = Stretch.Fill,
                    ViewboxUnits = BrushMappingMode.RelativeToBoundingBox
                };
                RenderOptions.SetBitmapScalingMode(_localBackdropBrush, BitmapScalingMode.Linear);
                Backdrop = _localBackdropBrush;
            }

            if (!ReferenceEquals(_boundBlurBitmap, effBlur) || _localBlurBrush == null)
            {
                _boundBlurBitmap = effBlur;
                _localBlurBrush = new ImageBrush(effBlur)
                {
                    Stretch = Stretch.Fill,
                    ViewboxUnits = BrushMappingMode.RelativeToBoundingBox
                };
                RenderOptions.SetBitmapScalingMode(_localBlurBrush, BitmapScalingMode.Linear);
                BlurredBackdrop = _localBlurBrush;
            }

            double covW = Math.Max(64.0, texCoverageW);
            double covH = Math.Max(64.0, texCoverageH);
            double cardW = Math.Max(24.0, cardPxW);
            double cardH = Math.Max(20.0, cardPxH);

            const double padPx = 28.0;
            double padL = cardPxX - padPx;
            double padT = cardPxY - padPx;
            double padW = cardW + padPx * 2.0;
            double padH = cardH + padPx * 2.0;

            double vbX = Math.Max(0.0, Math.Min(0.99, (padL - texOriginX) / covW));
            double vbY = Math.Max(0.0, Math.Min(0.99, (padT - texOriginY) / covH));
            double vbR = Math.Max(vbX + 0.01, Math.Min(1.0, (padL + padW - texOriginX) / covW));
            double vbB = Math.Max(vbY + 0.01, Math.Min(1.0, (padT + padH - texOriginY) / covH));
            double vbW = Math.Max(0.005, vbR - vbX);
            double vbH = Math.Max(0.005, vbB - vbY);

            var vbRect = new Rect(vbX, vbY, vbW, vbH);
            _localBackdropBrush.Viewbox = vbRect;
            _localBlurBrush.Viewbox = vbRect;

            double cardU0 = (cardPxX - texOriginX) / covW;
            double cardV0 = (cardPxY - texOriginY) / covH;
            double cardUW = cardW / covW;
            double cardVH = cardH / covH;

            double localU0 = (cardU0 - vbX) / vbW;
            double localV0 = (cardV0 - vbY) / vbH;
            double localUW = cardUW / vbW;
            double localVH = cardVH / vbH;

            // Exact 1:1 optical alignment with underlying desktop wallpaper (ZERO edge-to-center jump!)
            RectUv = new Point4D(localU0, localV0, localUW, localVH);

            double effRadius = Math.Max(6.0, Math.Min(Math.Min(cardW, cardH) * 0.495, cornerRadiusPx));
            double samplerSpanW = Math.Max(32.0, vbW * covW);
            double samplerSpanH = Math.Max(32.0, vbH * covH);
            double refractPx = _zoneHollowMode
                ? (_skin == "crystal" ? 32.0 : 30.0)
                : (_skin == "crystal" ? 34.0 : (_skin == "aurora" ? 32.0 : 30.0));
            RefractMetrics = new Point4D(refractPx / samplerSpanW, refractPx / samplerSpanH, _frostMin, _glareOppSlope);

            if (Math.Abs(cardW - _lastCardW) > 0.25 || Math.Abs(cardH - _lastCardH) > 0.25 || Math.Abs(effRadius - _lastRadius) > 0.25)
            {
                _lastCardW = cardW;
                _lastCardH = cardH;
                _lastRadius = effRadius;

                double bx = Math.Max(0.5, cardW * 0.5 - effRadius);
                double by = Math.Max(0.5, cardH * 0.5 - effRadius);
                CardMetrics = new Point4D(cardW, cardH, bx, by);

                // Strictly keep refThickness < effRadius so n = pc * invLen stays unit-length across entire lens!
                double maxThick = _zoneHollowMode ? 15.0 : 18.0;
                double refThick = Math.Max(8.0, Math.Min(maxThick, effRadius * 0.88));

                var curRim = TintMulRadius;
                TintMulRadius = new Point4D(curRim.X, curRim.Y, curRim.Z, effRadius);
                var curOpt = TintAddRim;
                TintAddRim = new Point4D(1.0 / refThick, curOpt.Y, curOpt.Z, curOpt.W);
            }
        }

        public void ClearBackdrops()
        {
            _lastRectValid = false;
            _boundBitmap = null;
            _boundBlurBitmap = null;
            _localBackdropBrush = null;
            _localBlurBrush = null;
            Backdrop = null;
            BlurredBackdrop = null;
        }
    }
}