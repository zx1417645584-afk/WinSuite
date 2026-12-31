#nullable enable
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.IO.Pipes;
using System.Text;
using System.Text.Json;
using System.Threading;
using System.Threading.Tasks;

namespace DeskPilot
{
    public static class ConsoleIpcCommand
    {
        public const string OpenTab = "OpenTab";
        public const string Activate = "Activate";
        public const string ConfigChanged = "ConfigChanged";
        public const string SyncZones = "SyncZones";
        public const string SyncBeauty = "SyncBeauty";
        public const string RefreshTray = "RefreshTray";
        public const string TriggerScreenshotTranslate = "TriggerScreenshotTranslate";
        public const string TriggerRadialMenu = "TriggerRadialMenu";
        public const string SyncTranslateHotkey = "SyncTranslateHotkey";
        public const string ExitAll = "ExitAll";
        public const string Ping = "Ping";
        public const string OpenTranslateText = "OpenTranslateText";
        public const string RecordTranslateHistory = "RecordTranslateHistory";
        public const string NotifyDesktopChanged = "NotifyDesktopChanged";
        public const string NotifyDaemonStatus = "NotifyDaemonStatus";
        public const string RefreshTab = "RefreshTab";
        public const string LiveDock = "LiveDock";
        public const string LiveTopBar = "LiveTopBar";
        public const string LiveSpatial = "LiveSpatial";
        public const string TaskbarAction = "TaskbarAction";
        public const string NativeWallpaperAction = "NativeWallpaperAction";
        public const string DaemonAction = "DaemonAction";
        public const string TriggerLaunchpad = "TriggerLaunchpad";
        public const string ClearClipboardHistory = "ClearClipboardHistory";
        public const string QueryHotkeyStatus = "QueryHotkeyStatus";
        public const string OpenQuickSearch = "OpenQuickSearch";
        public const string OpenClipboard = "OpenClipboard";
        public const string ToggleIsland = "ToggleIsland";
        public const string QueryDesktopLayout = "QueryDesktopLayout";
    }

    public sealed class DesktopLayoutItemDto
    {
        public string Id { get; set; } = "";
        public string Kind { get; set; } = "";
        public double X { get; set; }
        public double Y { get; set; }
        public double W { get; set; }
        public double H { get; set; }
    }

    public sealed class DesktopLayoutSnapshotDto
    {
        public double WorkLeft { get; set; }
        public double WorkTop { get; set; }
        public double WorkWidth { get; set; }
        public double WorkHeight { get; set; }
        public double DpiX { get; set; } = 1.0;
        public double DpiY { get; set; } = 1.0;
        public List<DesktopLayoutItemDto> Items { get; set; } = new();
    }

    public sealed class ConsoleHotkeyStatus
    {
        public bool TranslateRegistered { get; set; }
        public string TranslateError { get; set; } = "";
        public string TranslateHotkey { get; set; } = "";
        public bool RadialRegistered { get; set; }
        public string RadialError { get; set; } = "";
        public string RadialHotkey { get; set; } = "";
        public bool ClipboardRegistered { get; set; }
        public string ClipboardError { get; set; } = "";
        public string ClipboardHotkey { get; set; } = "";
        public bool QuickSearchRegistered { get; set; }
        public string QuickSearchError { get; set; } = "";
        public string QuickSearchHotkey { get; set; } = "";
        public bool DockRegistered { get; set; }
    }

    public sealed class ConsoleIpcMessage
    {
        public string Command { get; set; } = "";
        public int TabIndex { get; set; } = -1;
        public string Action { get; set; } = "";
        public double Value { get; set; }
        public string Arg0 { get; set; } = "";
        public string Arg1 { get; set; } = "";
        public string PayloadJson { get; set; } = "";
    }

    public sealed class ConsoleIpcResponse
    {
        public bool Ok { get; set; }
        public string Message { get; set; } = "";
        public string PayloadJson { get; set; } = "";
    }

    public sealed class ConsoleLaunchOptions
    {
        public bool IsConsoleHost { get; set; }
        public int OpenTab { get; set; } = -1;
        public int ParentPid { get; set; }
        public bool StartTray { get; set; }
        public bool SoftwareRender { get; set; }
        public bool LegacyResident { get; set; }
        public bool ScreenshotTranslate { get; set; }
        public bool RadialMenu { get; set; }
        public int WaitPid { get; set; }
        public int RecoveryCount { get; set; }
        public long RecoveryTs { get; set; }

        public static ConsoleLaunchOptions Parse(string[]? args)
        {
            var opts = new ConsoleLaunchOptions();
            if (args == null || args.Length == 0) return opts;

            for (int i = 0; i < args.Length; i++)
            {
                string a = args[i] ?? "";
                if (string.Equals(a, "--console-host", StringComparison.OrdinalIgnoreCase))
                    opts.IsConsoleHost = true;
                else if (string.Equals(a, "--tray", StringComparison.OrdinalIgnoreCase))
                    opts.StartTray = true;
                else if (string.Equals(a, "--software-render", StringComparison.OrdinalIgnoreCase))
                    opts.SoftwareRender = true;
                else if (string.Equals(a, "--legacy-resident", StringComparison.OrdinalIgnoreCase))
                    opts.LegacyResident = true;
                else if (string.Equals(a, "--screenshot-translate", StringComparison.OrdinalIgnoreCase))
                    opts.ScreenshotTranslate = true;
                else if (string.Equals(a, "--radial-menu", StringComparison.OrdinalIgnoreCase))
                    opts.RadialMenu = true;
                else if (i + 1 < args.Length)
                {
                    string next = args[i + 1] ?? "";
                    if (string.Equals(a, "--open-tab", StringComparison.OrdinalIgnoreCase) && int.TryParse(next, NumberStyles.Integer, CultureInfo.InvariantCulture, out int tab))
                        opts.OpenTab = tab;
                    else if (string.Equals(a, "--parent-pid", StringComparison.OrdinalIgnoreCase) && int.TryParse(next, NumberStyles.Integer, CultureInfo.InvariantCulture, out int ppid))
                        opts.ParentPid = ppid;
                    else if (string.Equals(a, "--wait-pid", StringComparison.OrdinalIgnoreCase) && int.TryParse(next, NumberStyles.Integer, CultureInfo.InvariantCulture, out int wpid))
                        opts.WaitPid = wpid;
                    else if (string.Equals(a, "--recovery-count", StringComparison.OrdinalIgnoreCase) && int.TryParse(next, NumberStyles.Integer, CultureInfo.InvariantCulture, out int rc))
                        opts.RecoveryCount = rc;
                    else if (string.Equals(a, "--recovery-ts", StringComparison.OrdinalIgnoreCase) && long.TryParse(next, NumberStyles.Integer, CultureInfo.InvariantCulture, out long rts))
                        opts.RecoveryTs = rts;
                }
            }
            return opts;
        }

        public static string BuildConsoleHostArguments(int openTab, int parentPid, bool softwareRender)
        {
            int safeTab = (openTab >= 0 && openTab <= 9) ? openTab : 0;
            var parts = new List<string>
            {
                "--console-host",
                "--open-tab",
                safeTab.ToString(CultureInfo.InvariantCulture),
                "--parent-pid",
                parentPid.ToString(CultureInfo.InvariantCulture)
            };
            if (softwareRender) parts.Add("--software-render");
            return string.Join(" ", parts);
        }
    }

    /// <summary>
    /// Lightweight per-user NamedPipe bidirectional JSON IPC channel between the resident desktop shell
    /// and the on-demand --console-host MainWindow child process. Zero polling (async WaitForConnectionAsync).
    /// </summary>
    public static class ConsoleHostIpc
    {
        private static readonly JsonSerializerOptions JsonOpts = new JsonSerializerOptions
        {
            PropertyNameCaseInsensitive = true,
            IncludeFields = true
        };

        public static string SanitizePipeUser(string? userName)
        {
            string raw = string.IsNullOrWhiteSpace(userName) ? "User" : userName.Trim();
            var sb = new StringBuilder(raw.Length);
            for (int i = 0; i < raw.Length; i++)
            {
                char ch = raw[i];
                if (char.IsLetterOrDigit(ch) || ch == '_' || ch == '-')
                    sb.Append(ch);
                else
                    sb.Append('_');
            }
            return sb.Length > 0 ? sb.ToString() : "User";
        }

        public static string GetResidentPipeName()
        {
            return "DeskPilot_ConsoleIpc_" + SanitizePipeUser(Environment.UserName);
        }

        public static string GetConsoleChildPipeName()
        {
            return GetResidentPipeName() + "_Host";
        }

        /// <summary>
        /// M3 host-first resolver: prefers pure-Rust `deskpilot-host.exe` (~10-18 MB RAM) whenever present
        /// alongside `DeskPilot.exe`, falling back seamlessly to `DeskPilot.exe` otherwise.
        /// </summary>
        public static string ResolvePreferredResidentExecutable(string? baseDir)
        {
            string dir = string.IsNullOrWhiteSpace(baseDir) ? AppContext.BaseDirectory : baseDir.Trim();
            string rustHost = Path.Combine(dir, "deskpilot-host.exe");
            if (File.Exists(rustHost))
                return rustHost;
            return Path.Combine(dir, "DeskPilot.exe");
        }

        public static string BuildAutoStartCommandLine(string? baseDir)
        {
            return "\"" + ResolvePreferredResidentExecutable(baseDir) + "\" --tray";
        }

        /// <summary>
        /// Checks `%AppData%\DeskPilot\config.json` to see if the user has enabled flagship WPF desktop surfaces
        /// (6-column Dynamic Island, Desktop Organizer capsule, Desktop Widgets, Flagship Dock with Launchpad/ControlCenter,
        /// or Live-Refracting Liquid Glass Zone Frames) that require full WPF visuals + GPU HLSL shaders.
        /// </summary>
        public static bool RequiresFlagshipWpfHost()
        {
            try
            {
                string appData = Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData);
                if (string.IsNullOrEmpty(appData)) return false;
                string cfgPath = Path.Combine(appData, "DeskPilot", "config.json");
                if (!File.Exists(cfgPath)) return false;
                return RequiresFlagshipWpfHostFromJson(File.ReadAllText(cfgPath, Encoding.UTF8));
            }
            catch
            {
                return false;
            }
        }

        internal static bool RequiresFlagshipWpfHostFromJson(string json)
        {
            if (string.IsNullOrWhiteSpace(json)) return false;
            try
            {
                using var doc = JsonDocument.Parse(json);
                var root = doc.RootElement;
                if (root.TryGetProperty("DynamicIsland", out var di)
                    && di.ValueKind == JsonValueKind.Object
                    && di.TryGetProperty("Enabled", out var diEn)
                    && diEn.ValueKind == JsonValueKind.True)
                    return true;
                if (root.TryGetProperty("DesktopOrganizer", out var org)
                    && org.ValueKind == JsonValueKind.Object
                    && org.TryGetProperty("Enabled", out var orgEn)
                    && orgEn.ValueKind == JsonValueKind.True)
                    return true;
                if (root.TryGetProperty("Dock", out var dk)
                    && dk.ValueKind == JsonValueKind.Object
                    && dk.TryGetProperty("Enabled", out var dkEn)
                    && dkEn.ValueKind == JsonValueKind.True)
                    return true;
                if (root.TryGetProperty("ShowDesktopZoneFrames", out var szf)
                    && szf.ValueKind == JsonValueKind.True)
                {
                    string style = "liquid";
                    if (root.TryGetProperty("ZoneFrameStyle", out var zfs) && zfs.ValueKind == JsonValueKind.String)
                        style = (zfs.GetString() ?? "liquid").Trim().ToLowerInvariant();
                    if (style == "liquid" || style == "aurora" || style == "crystal")
                        return true;
                }
                if (root.TryGetProperty("DesktopWidgets", out var dw) && dw.ValueKind == JsonValueKind.Object)
                {
                    foreach (string k in new[] { "ClockEnabled", "WeatherEnabled", "TodoEnabled", "MediaEnabled", "PerfEnabled", "CalendarEnabled", "AlmanacEnabled", "SpectrumEnabled", "PomodoroEnabled", "PhotoEnabled", "CountdownEnabled", "NoteEnabled" })
                    {
                        if (dw.TryGetProperty(k, out var kv) && kv.ValueKind == JsonValueKind.True)
                            return true;
                    }
                }
                if (root.TryGetProperty("CustomWidgets", out var cw) && cw.ValueKind == JsonValueKind.Array)
                {
                    foreach (var item in cw.EnumerateArray())
                    {
                        if (item.ValueKind == JsonValueKind.Object
                            && item.TryGetProperty("Enabled", out var en)
                            && en.ValueKind == JsonValueKind.True)
                            return true;
                    }
                }
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("ConsoleHostIpc.HasEnabledCustomWidget", diagEx);
            }
            return false;
        }

        public const string RustHostMutexName = "DeskPilot_RustHost_SingleInstance";
        public const string LiveSpatial = ConsoleIpcCommand.LiveSpatial;

        /// <summary>
        /// True when running inside the on-demand `--console-host` child process talking to a resident host over IPC.
        /// </summary>
        public static bool IsConnected
        {
            get { return Program.IsConsoleHostMode; }
        }

        /// <summary>
        /// Non-blocking 0.01ms kernel probe checking whether pure-Rust `deskpilot-host.exe` currently owns its
        /// single-instance mutex (`DeskPilot_RustHost_SingleInstance`).
        /// </summary>
        public static bool IsRustHostMutexPresent()
        {
            try
            {
                if (Mutex.TryOpenExisting(RustHostMutexName, out Mutex? existing))
                {
                    existing?.Dispose();
                    return true;
                }
            }
            catch (UnauthorizedAccessException)
            {
                // Mutex exists in another privilege context (e.g., elevated host)
                return true;
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("ConsoleHostIpc.IsRustHostMutexPresent", diagEx);
            }
            return false;
        }

        public static Task<ConsoleIpcResponse?> SendToResidentAsync(ConsoleIpcMessage message, int timeoutMs = 200)
        {
            return SendAsync(GetResidentPipeName(), message, timeoutMs);
        }

        public static ConsoleHotkeyStatus? QueryResidentHotkeyStatus(int timeoutMs = 150)
        {
            var resp = Send(GetResidentPipeName(), new ConsoleIpcMessage
            {
                Command = ConsoleIpcCommand.QueryHotkeyStatus
            }, timeoutMs);
            if (resp == null || !resp.Ok || string.IsNullOrWhiteSpace(resp.PayloadJson))
                return null;
            try
            {
                return DeserializePayload<ConsoleHotkeyStatus>(resp.PayloadJson);
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("ConsoleHostIpc.QueryResidentHotkeyStatus", diagEx);
                return null;
            }
        }

        public static DesktopLayoutSnapshotDto? QueryResidentDesktopLayout(int timeoutMs = 180)
        {
            if (!IsConnected && !IsRustHostMutexPresent())
                return null;
            try
            {
                int safeTimeout = Math.Max(20, Math.Min(180, timeoutMs));
                var resp = Send(GetResidentPipeName(), new ConsoleIpcMessage
                {
                    Command = ConsoleIpcCommand.QueryDesktopLayout
                }, safeTimeout);
                if (resp == null || !resp.Ok || string.IsNullOrWhiteSpace(resp.PayloadJson))
                    return null;
                var dto = DeserializePayload<DesktopLayoutSnapshotDto>(resp.PayloadJson);
                if (dto == null) return null;
                if (dto.Items == null) dto.Items = new List<DesktopLayoutItemDto>();
                return dto;
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("ConsoleHostIpc.QueryResidentDesktopLayout", diagEx);
                return null;
            }
        }

        /// <summary>
        /// M3 compatibility bridge: when `DeskPilot.exe` is launched interactively without `--console-host`
        /// or `--legacy-resident`, forwards to an already-running resident host or launches sibling
        /// `deskpilot-host.exe` so a competing second WPF resident overlay layer is NEVER spawned.
        /// </summary>
        public static bool TryDelegateToRustHost(string? baseDir, ConsoleLaunchOptions opts)
        {
            if (opts == null || opts.IsConsoleHost || opts.LegacyResident)
                return false;

            int tab = (opts.OpenTab >= 0 && opts.OpenTab <= 9) ? opts.OpenTab : 0;
            string residentPipe = GetResidentPipeName();
            var ping = Send(residentPipe, new ConsoleIpcMessage { Command = ConsoleIpcCommand.Ping }, 120);
            if (ping != null && ping.Ok)
            {
                if (!opts.StartTray)
                {
                    Send(residentPipe, new ConsoleIpcMessage { Command = ConsoleIpcCommand.OpenTab, TabIndex = tab }, 250);
                }
                return true;
            }

            // Hard dual-host boundary guard: if pure-Rust `deskpilot-host.exe` already owns its single-instance
            // mutex (even while mid-startup before its pipe accepts), wake it cleanly and NEVER spawn a competing WPF host!
            if (IsRustHostMutexPresent())
            {
                if (!opts.StartTray)
                {
                    var wake = Send(residentPipe, new ConsoleIpcMessage { Command = ConsoleIpcCommand.OpenTab, TabIndex = tab }, 400);
                    if (wake == null || !wake.Ok)
                    {
                        try
                        {
                            using var ev = EventWaitHandle.OpenExisting(Program.ShowConsoleEventName);
                            ev.Set();
                        }
                        catch (Exception diagEx)
                        {
                            DiagLog.Swallow("ConsoleHostIpc.TryDelegateToRustHost.WakeEvent", diagEx);
                        }
                    }
                }
                return true;
            }

            string dir = string.IsNullOrWhiteSpace(baseDir) ? AppContext.BaseDirectory : baseDir.Trim();
            string rustHost = Path.Combine(dir, "deskpilot-host.exe");
            if (!File.Exists(rustHost))
                return false;

            try
            {
                string hostArgs = opts.StartTray
                    ? "--tray"
                    : ("--open-console --open-tab " + tab.ToString(CultureInfo.InvariantCulture));
                var psi = new ProcessStartInfo(rustHost, hostArgs)
                {
                    WorkingDirectory = dir,
                    UseShellExecute = false
                };
                using var proc = Process.Start(psi);
                return proc != null;
            }
            catch (Exception diagEx)
            {
                DiagLog.Swallow("ConsoleHostIpc.TryDelegateToRustHost", diagEx);
                return false;
            }
        }

        public static string LastClientError { get; private set; } = "";

        public static ConsoleIpcResponse? Send(string pipeName, ConsoleIpcMessage message, int timeoutMs = 250)
        {
            if (string.IsNullOrWhiteSpace(pipeName) || message == null) return null;
            try
            {
                using var client = new NamedPipeClientStream(
                    ".",
                    pipeName,
                    PipeDirection.InOut,
                    PipeOptions.CurrentUserOnly);
                client.Connect(Math.Max(20, timeoutMs));

                string reqJson = JsonSerializer.Serialize(message, JsonOpts);
                using var writer = new StreamWriter(client, new UTF8Encoding(false), 4096, true) { AutoFlush = true };
                writer.WriteLine(reqJson);
                writer.Flush();

                using var reader = new StreamReader(client, Encoding.UTF8, false, 4096, true);
                string? respLine = reader.ReadLine();
                LastClientError = "";
                if (string.IsNullOrWhiteSpace(respLine))
                {
                    LastClientError = "EmptyResponse";
                    return null;
                }
                return JsonSerializer.Deserialize<ConsoleIpcResponse>(respLine, JsonOpts);
            }
            catch (Exception ex)
            {
                LastClientError = ex.GetType().Name + ": " + ex.Message;
                return null;
            }
        }

        public static Task<ConsoleIpcResponse?> SendAsync(string pipeName, ConsoleIpcMessage message, int timeoutMs = 250)
        {
            return Task.Run(() => Send(pipeName, message, timeoutMs));
        }

        internal static string SerializePayload<T>(T value)
        {
            return JsonSerializer.Serialize(value, JsonOpts);
        }

        internal static T? DeserializePayload<T>(string? json)
        {
            if (string.IsNullOrWhiteSpace(json)) return default;
            return JsonSerializer.Deserialize<T>(json, JsonOpts);
        }
    }

    public sealed class ConsoleHostIpcServer : IDisposable
    {
        private static readonly JsonSerializerOptions JsonOpts = new JsonSerializerOptions
        {
            PropertyNameCaseInsensitive = true,
            IncludeFields = true
        };

        private readonly string _pipeName;
        private readonly Func<ConsoleIpcMessage, ConsoleIpcResponse> _handler;
        private readonly CancellationTokenSource _cts = new CancellationTokenSource();
        private readonly ManualResetEventSlim _firstListening = new ManualResetEventSlim(false);
        private readonly Task _acceptLoop;
        private volatile bool _disposed;

        public ConsoleHostIpcServer(string pipeName, Func<ConsoleIpcMessage, ConsoleIpcResponse> handler)
        {
            _pipeName = pipeName ?? throw new ArgumentNullException(nameof(pipeName));
            _handler = handler ?? throw new ArgumentNullException(nameof(handler));
            _acceptLoop = Task.Run(AcceptLoopAsync);
            _firstListening.Wait(500);
        }

        private async Task AcceptLoopAsync()
        {
            while (!_cts.IsCancellationRequested && !_disposed)
            {
                NamedPipeServerStream? server = null;
                try
                {
                    server = new NamedPipeServerStream(
                        _pipeName,
                        PipeDirection.InOut,
                        4,
                        PipeTransmissionMode.Byte,
                        PipeOptions.Asynchronous | PipeOptions.CurrentUserOnly);

                    Task waitTask = server.WaitForConnectionAsync(_cts.Token);
                    _firstListening.Set();
                    await waitTask.ConfigureAwait(false);
                    if (_cts.IsCancellationRequested || _disposed)
                    {
                        server.Dispose();
                        break;
                    }

                    // Handle connected client concurrently so next caller never stalls
                    NamedPipeServerStream connectedPipe = server;
                    server = null;
                    _ = Task.Run(() => HandleClientAsync(connectedPipe));
                }
                catch (OperationCanceledException)
                {
                    server?.Dispose();
                    break;
                }
                catch (Exception ex)
                {
                    server?.Dispose();
                    DiagLog.Swallow("ConsoleHostIpcServer.AcceptLoopAsync", ex);
                    if (!_cts.IsCancellationRequested)
                    {
                        try { await Task.Delay(50, _cts.Token).ConfigureAwait(false); } catch { break; }
                    }
                }
            }
        }

        private async Task HandleClientAsync(NamedPipeServerStream pipe)
        {
            using (pipe)
            {
                try
                {
                    using var reader = new StreamReader(pipe, Encoding.UTF8, false, 4096, true);
                    string? line = await reader.ReadLineAsync().ConfigureAwait(false);
                    ConsoleIpcResponse response;
                    if (string.IsNullOrWhiteSpace(line))
                    {
                        response = new ConsoleIpcResponse { Ok = false, Message = "Empty IPC payload" };
                    }
                    else
                    {
                        ConsoleIpcMessage? msg = JsonSerializer.Deserialize<ConsoleIpcMessage>(line, JsonOpts);
                        if (msg == null)
                        {
                            response = new ConsoleIpcResponse { Ok = false, Message = "Invalid IPC JSON" };
                        }
                        else if (string.Equals(msg.Command, ConsoleIpcCommand.Ping, StringComparison.OrdinalIgnoreCase))
                        {
                            response = new ConsoleIpcResponse { Ok = true, Message = "Pong" };
                        }
                        else
                        {
                            response = _handler(msg) ?? new ConsoleIpcResponse { Ok = true };
                        }
                    }

                    string respJson = JsonSerializer.Serialize(response, JsonOpts);
                    using var writer = new StreamWriter(pipe, new UTF8Encoding(false), 4096, true) { AutoFlush = true };
                    await writer.WriteLineAsync(respJson).ConfigureAwait(false);
                    await writer.FlushAsync().ConfigureAwait(false);
                    try { pipe.WaitForPipeDrain(); } catch (Exception diagEx) { DiagLog.Swallow("ConsoleHostIpcServer.WaitForPipeDrain", diagEx); }
                }
                catch (Exception ex)
                {
                    DiagLog.Swallow("ConsoleHostIpcServer.HandleClientAsync", ex);
                }
            }
        }

        public void Dispose()
        {
            if (_disposed) return;
            _disposed = true;
            try { _cts.Cancel(); } catch (Exception diagEx) { DiagLog.Swallow("ConsoleHostIpcServer.DisposeCancel", diagEx); }
            try { _acceptLoop.Wait(250); } catch (Exception diagEx) { DiagLog.Swallow("ConsoleHostIpcServer.DisposeWait", diagEx); }
            _firstListening.Dispose();
            _cts.Dispose();
        }
    }
}
