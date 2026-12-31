using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Web.Script.Serialization;
using System.Windows.Media;
using System.Windows.Media.Imaging;
using Microsoft.Win32;


namespace DeskPilot
{
    public sealed partial class NativeWallpaperEngine
    {
        // ======================== Win32 P/Invoke ========================
        private delegate IntPtr WndProcDelegate(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);
        private delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);

        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
        private struct WNDCLASSEXW
        {
            public uint cbSize;
            public uint style;
            public IntPtr lpfnWndProc;
            public int cbClsExtra;
            public int cbWndExtra;
            public IntPtr hInstance;
            public IntPtr hIcon;
            public IntPtr hCursor;
            public IntPtr hbrBackground;
            public string lpszMenuName;
            public string lpszClassName;
            public IntPtr hIconSm;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct MSG
        {
            public IntPtr hwnd;
            public uint message;
            public IntPtr wParam;
            public IntPtr lParam;
            public uint time;
            public POINT pt;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct POINT { public int X; public int Y; }

        [StructLayout(LayoutKind.Sequential)]
        private struct RECT { public int Left; public int Top; public int Right; public int Bottom; }

        [StructLayout(LayoutKind.Sequential)]
        private struct BITMAPINFOHEADER
        {
            public uint biSize;
            public int biWidth;
            public int biHeight;
            public ushort biPlanes;
            public ushort biBitCount;
            public uint biCompression;
            public uint biSizeImage;
            public int biXPelsPerMeter;
            public int biYPelsPerMeter;
            public uint biClrUsed;
            public uint biClrImportant;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct PIXELFORMATDESCRIPTOR
        {
            public ushort nSize;
            public ushort nVersion;
            public uint dwFlags;
            public byte iPixelType;
            public byte cColorBits;
            public byte cRedBits;
            public byte cRedShift;
            public byte cGreenBits;
            public byte cGreenShift;
            public byte cBlueBits;
            public byte cBlueShift;
            public byte cAlphaBits;
            public byte cAlphaShift;
            public byte cAccumBits;
            public byte cAccumRedBits;
            public byte cAccumGreenBits;
            public byte cAccumBlueBits;
            public byte cAccumAlphaBits;
            public byte cDepthBits;
            public byte cStencilBits;
            public byte cAuxBuffers;
            public byte iLayerType;
            public byte bReserved;
            public uint dwLayerMask;
            public uint dwVisibleMask;
            public uint dwDamageMask;
        }

        [LibraryImport("kernel32.dll", StringMarshalling = StringMarshalling.Utf16)]
        private static partial IntPtr GetModuleHandleW(string lpModuleName);

        [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        private static extern ushort RegisterClassExW(ref WNDCLASSEXW lpwcx);

        [LibraryImport("user32.dll", StringMarshalling = StringMarshalling.Utf16, SetLastError = true)]
        private static partial IntPtr CreateWindowExW(
            uint dwExStyle, string lpClassName, string lpWindowName, uint dwStyle,
            int x, int y, int nWidth, int nHeight,
            IntPtr hWndParent, IntPtr hMenu, IntPtr hInstance, IntPtr lpParam);

        [LibraryImport("user32.dll")]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static partial bool DestroyWindow(IntPtr hWnd);

        [LibraryImport("user32.dll", EntryPoint = "PostMessageW")]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static partial bool PostMessage(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);

        [LibraryImport("user32.dll")]
        private static partial IntPtr DefWindowProcW(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);

        [LibraryImport("user32.dll")]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static partial bool PeekMessageW(out MSG lpMsg, IntPtr hWnd, uint wMsgFilterMin, uint wMsgFilterMax, uint wRemoveMsg);

        [LibraryImport("user32.dll")]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static partial bool TranslateMessage(ref MSG lpMsg);

        [LibraryImport("user32.dll")]
        private static partial IntPtr DispatchMessageW(ref MSG lpMsg);

        [LibraryImport("user32.dll")]
        private static partial IntPtr GetDC(IntPtr hWnd);

        [LibraryImport("user32.dll")]
        private static partial int ReleaseDC(IntPtr hWnd, IntPtr hDC);

        [LibraryImport("user32.dll", StringMarshalling = StringMarshalling.Utf16)]
        private static partial IntPtr FindWindowW(string lpClassName, string lpWindowName);

        [LibraryImport("user32.dll", StringMarshalling = StringMarshalling.Utf16)]
        private static partial IntPtr FindWindowExW(IntPtr hwndParent, IntPtr hwndChildAfter, string lpszClass, string lpszWindow);

        [DllImport("user32.dll")]
        private static extern bool EnumWindows(EnumWindowsProc lpEnumFunc, IntPtr lParam);

        [LibraryImport("user32.dll")]
        private static partial IntPtr SendMessageTimeoutW(IntPtr hWnd, uint Msg, IntPtr wParam, IntPtr lParam, uint fuFlags, uint uTimeout, out IntPtr lpdwResult);

        [LibraryImport("user32.dll")]
        private static partial IntPtr SetParent(IntPtr hWndChild, IntPtr hWndNewParent);

        [LibraryImport("user32.dll")]
        private static partial IntPtr GetParent(IntPtr hWnd);

        [LibraryImport("user32.dll")]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static partial bool IsWindow(IntPtr hWnd);

        [LibraryImport("user32.dll")]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static partial bool SetWindowPos(IntPtr hWnd, IntPtr hWndInsertAfter, int X, int Y, int cx, int cy, uint uFlags);

        [LibraryImport("user32.dll")]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static partial bool ShowWindow(IntPtr hWnd, int nCmdShow);

        [LibraryImport("user32.dll")]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static partial bool ScreenToClient(IntPtr hWnd, ref POINT lpPoint);

        [LibraryImport("user32.dll")]
        private static partial IntPtr GetForegroundWindow();

        [LibraryImport("user32.dll")]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static partial bool IsWindowVisible(IntPtr hWnd);

        [LibraryImport("user32.dll")]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static partial bool IsIconic(IntPtr hWnd);

        [LibraryImport("user32.dll")]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static partial bool GetWindowRect(IntPtr hWnd, out RECT lpRect);

        [LibraryImport("user32.dll")]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static partial bool GetClientRect(IntPtr hWnd, out RECT lpRect);

        [LibraryImport("user32.dll")]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static partial bool ValidateRect(IntPtr hWnd, IntPtr lpRect);

        [LibraryImport("user32.dll")]
        private static partial int GetWindowLongW(IntPtr hWnd, int nIndex);

        [LibraryImport("user32.dll")]
        private static partial int SetWindowLongW(IntPtr hWnd, int nIndex, int dwNewLong);

        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        private static extern int GetClassNameW(IntPtr hWnd, StringBuilder lpClassName, int nMaxCount);

        [LibraryImport("user32.dll")]
        private static partial uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);

        [LibraryImport("user32.dll", StringMarshalling = StringMarshalling.Utf16)]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static partial bool SystemParametersInfoW(uint uiAction, uint uiParam, string pvParam, uint fWinIni);

        [LibraryImport("user32.dll")]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static partial bool SystemParametersInfoW(uint uiAction, uint uiParam, out int pvParam, uint fWinIni);

        [LibraryImport("user32.dll")]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static partial bool SystemParametersInfoW(uint uiAction, uint uiParam, IntPtr pvParam, uint fWinIni);

        [LibraryImport("dwmapi.dll")]
        private static partial int DwmGetWindowAttribute(IntPtr hwnd, int dwAttribute, out int pvAttribute, int cbAttribute);

        [LibraryImport("dwmapi.dll")]
        private static partial int DwmGetWindowAttribute(IntPtr hwnd, int dwAttribute, out RECT pvAttribute, int cbAttribute);

        [LibraryImport("dwmapi.dll")]
        private static partial int DwmFlush();

        [LibraryImport("shell32.dll")]
        private static partial int SHQueryUserNotificationState(out int pquns);

        [LibraryImport("gdi32.dll")]
        private static partial int ChoosePixelFormat(IntPtr hdc, ref PIXELFORMATDESCRIPTOR ppfd);

        [LibraryImport("gdi32.dll")]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static partial bool SetPixelFormat(IntPtr hdc, int iPixelFormat, ref PIXELFORMATDESCRIPTOR ppfd);

        [LibraryImport("gdi32.dll")]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static partial bool SwapBuffers(IntPtr hdc);

        [LibraryImport("gdi32.dll")]
        private static partial int GetDeviceCaps(IntPtr hdc, int nIndex);

        [LibraryImport("gdi32.dll")]
        private static partial int StretchDIBits(
            IntPtr hdc,
            int xDest, int yDest, int DestWidth, int DestHeight,
            int xSrc, int ySrc, int SrcWidth, int SrcHeight,
            IntPtr lpBits, ref BITMAPINFOHEADER lpbmi, uint iUsage, uint rop);

        [LibraryImport("winmm.dll")]
        private static partial uint timeBeginPeriod(uint uPeriod);

        [LibraryImport("winmm.dll")]
        private static partial uint timeEndPeriod(uint uPeriod);

        // ======================== OpenGL Core 1.1 P/Invoke ========================
        [LibraryImport("opengl32.dll")]
        private static partial IntPtr wglCreateContext(IntPtr hdc);

        [LibraryImport("opengl32.dll")]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static partial bool wglMakeCurrent(IntPtr hdc, IntPtr hglrc);

        [LibraryImport("opengl32.dll")]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static partial bool wglDeleteContext(IntPtr hglrc);

        [LibraryImport("opengl32.dll", StringMarshalling = StringMarshalling.Utf8)]
        private static partial IntPtr wglGetProcAddress(string lpszProc);

        [LibraryImport("opengl32.dll")]
        private static partial IntPtr glGetString(uint name);

        [LibraryImport("opengl32.dll")]
        private static partial void glViewport(int x, int y, int width, int height);

        [LibraryImport("opengl32.dll")]
        private static partial void glClearColor(float r, float g, float b, float a);

        [LibraryImport("opengl32.dll")]
        private static partial void glClear(uint mask);

        [LibraryImport("opengl32.dll")]
        private static partial void glGenTextures(int n, [Out] uint[] textures);

        [LibraryImport("opengl32.dll")]
        private static partial void glDeleteTextures(int n, [In] uint[] textures);

        [LibraryImport("opengl32.dll")]
        private static partial void glBindTexture(uint target, uint texture);

        [LibraryImport("opengl32.dll")]
        private static partial void glTexParameteri(uint target, uint pname, int param);

        [LibraryImport("opengl32.dll")]
        private static partial void glTexParameterf(uint target, uint pname, float param);

        [LibraryImport("opengl32.dll")]
        private static partial void glGetFloatv(uint pname, out float param);

        [LibraryImport("opengl32.dll")]
        private static partial void glPixelStorei(uint pname, int param);

        [LibraryImport("opengl32.dll")]
        private static partial void glTexImage2D(uint target, int level, int internalformat, int width, int height, int border, uint format, uint type, IntPtr pixels);

        [LibraryImport("opengl32.dll")]
        private static partial void glBegin(uint mode);

        [LibraryImport("opengl32.dll")]
        private static partial void glEnd();

        [LibraryImport("opengl32.dll")]
        private static partial void glVertex2f(float x, float y);

        [LibraryImport("opengl32.dll")]
        private static partial void glFinish();

        [LibraryImport("opengl32.dll")]
        private static partial void glDisable(uint cap);

        [LibraryImport("opengl32.dll")]
        private static partial uint glGetError();

        [LibraryImport("opengl32.dll")]
        private static partial void glReadPixels(int x, int y, int width, int height, uint format, uint type, IntPtr pixels);

        // ======================== OpenGL 2.0+ Dynamic Delegates ========================
        [UnmanagedFunctionPointer(CallingConvention.StdCall)]
        private delegate uint GlCreateShaderDel(uint type);
        [UnmanagedFunctionPointer(CallingConvention.StdCall)]
        private delegate void GlShaderSourceDel(uint shader, int count, IntPtr[] strings, int[] lengths);
        [UnmanagedFunctionPointer(CallingConvention.StdCall)]
        private delegate void GlCompileShaderDel(uint shader);
        [UnmanagedFunctionPointer(CallingConvention.StdCall)]
        private delegate void GlGetShaderivDel(uint shader, uint pname, out int param);
        [UnmanagedFunctionPointer(CallingConvention.StdCall)]
        private delegate void GlGetShaderInfoLogDel(uint shader, int maxLength, out int length, StringBuilder infoLog);
        [UnmanagedFunctionPointer(CallingConvention.StdCall)]
        private delegate void GlDeleteShaderDel(uint shader);

        [UnmanagedFunctionPointer(CallingConvention.StdCall)]
        private delegate uint GlCreateProgramDel();
        [UnmanagedFunctionPointer(CallingConvention.StdCall)]
        private delegate void GlAttachShaderDel(uint program, uint shader);
        [UnmanagedFunctionPointer(CallingConvention.StdCall)]
        private delegate void GlLinkProgramDel(uint program);
        [UnmanagedFunctionPointer(CallingConvention.StdCall)]
        private delegate void GlGetProgramivDel(uint program, uint pname, out int param);
        [UnmanagedFunctionPointer(CallingConvention.StdCall)]
        private delegate void GlGetProgramInfoLogDel(uint program, int maxLength, out int length, StringBuilder infoLog);
        [UnmanagedFunctionPointer(CallingConvention.StdCall)]
        private delegate void GlUseProgramDel(uint program);
        [UnmanagedFunctionPointer(CallingConvention.StdCall)]
        private delegate void GlDeleteProgramDel(uint program);

        [UnmanagedFunctionPointer(CallingConvention.StdCall, CharSet = CharSet.Ansi)]
        private delegate int GlGetUniformLocationDel(uint program, string name);
        [UnmanagedFunctionPointer(CallingConvention.StdCall)]
        private delegate void GlUniform1iDel(int location, int v0);
        [UnmanagedFunctionPointer(CallingConvention.StdCall)]
        private delegate void GlUniform1fDel(int location, float v0);
        [UnmanagedFunctionPointer(CallingConvention.StdCall)]
        private delegate void GlUniform2fDel(int location, float v0, float v1);

        [UnmanagedFunctionPointer(CallingConvention.StdCall)]
        private delegate void GlActiveTextureDel(uint texture);
        [UnmanagedFunctionPointer(CallingConvention.StdCall)]
        private delegate void GlGenerateMipmapDel(uint target);
        [UnmanagedFunctionPointer(CallingConvention.StdCall)]
        private delegate bool WglSwapIntervalEXTDel(int interval);
        [UnmanagedFunctionPointer(CallingConvention.StdCall)]
        private delegate void GlGenFramebuffersDel(int n, uint[] framebuffers);
        [UnmanagedFunctionPointer(CallingConvention.StdCall)]
        private delegate void GlBindFramebufferDel(uint target, uint framebuffer);
        [UnmanagedFunctionPointer(CallingConvention.StdCall)]
        private delegate void GlFramebufferTexture2DDel(uint target, uint attachment, uint textarget, uint texture, int level);
        [UnmanagedFunctionPointer(CallingConvention.StdCall)]
        private delegate void GlDeleteFramebuffersDel(int n, uint[] framebuffers);
        [UnmanagedFunctionPointer(CallingConvention.StdCall)]
        private delegate uint GlCheckFramebufferStatusDel(uint target);

        // OpenGL Constants
        private const uint GL_COLOR_BUFFER_BIT = 0x00004000;
        private const uint GL_TRIANGLE_STRIP = 0x0005;
        private const uint GL_TEXTURE_2D = 0x0DE1;
        private const uint GL_UNSIGNED_BYTE = 0x1401;
        private const uint GL_BGRA = 0x80E1;
        private const int GL_RGBA8 = 0x8058;
        private const uint GL_TEXTURE_MAG_FILTER = 0x2800;
        private const uint GL_TEXTURE_MIN_FILTER = 0x2801;
        private const uint GL_TEXTURE_WRAP_S = 0x2802;
        private const uint GL_TEXTURE_WRAP_T = 0x2803;
        private const int GL_LINEAR = 0x2601;
        private const int GL_LINEAR_MIPMAP_LINEAR = 0x2703;
        private const int GL_CLAMP_TO_EDGE = 0x812F;
        private const uint GL_UNPACK_ALIGNMENT = 0x0CF5;
        private const uint GL_PACK_ALIGNMENT = 0x0D05;
        private const uint GL_TEXTURE0 = 0x84C0;
        private const uint GL_TEXTURE_MAX_ANISOTROPY_EXT = 0x84FE;
        private const uint GL_MAX_TEXTURE_MAX_ANISOTROPY_EXT = 0x84FF;
        private const uint GL_VERTEX_SHADER = 0x8B31;
        private const uint GL_FRAGMENT_SHADER = 0x8B30;
        private const uint GL_COMPILE_STATUS = 0x8B81;
        private const uint GL_LINK_STATUS = 0x8B82;
        private const uint GL_RENDERER = 0x1F01;
        private const uint GL_VERSION = 0x1F02;
        private const uint GL_DEPTH_TEST = 0x0B71;
        private const uint GL_CULL_FACE = 0x0B44;
        private const uint GL_BLEND = 0x0BE2;
        private const uint GL_SCISSOR_TEST = 0x0C11;
        private const uint GL_FRAMEBUFFER = 0x8D40;
        private const uint GL_COLOR_ATTACHMENT0 = 0x8CE0;
        private const uint GL_FRAMEBUFFER_COMPLETE = 0x8CD5;

        private const string VERT_GLSL =
            "#version 120\n" +
            "varying vec2 vScreen;\n" +
            "void main() {\n" +
            "  vScreen = gl_Vertex.xy * 0.5 + 0.5;\n" +
            "  vScreen.y = 1.0 - vScreen.y;\n" +
            "  gl_Position = vec4(gl_Vertex.xy, 0.0, 1.0);\n" +
            "}\n";

    }
}
