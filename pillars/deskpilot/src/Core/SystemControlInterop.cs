using System;
using System.Diagnostics;
using System.Net.NetworkInformation;
using System.Runtime.InteropServices;
using System.Threading;
using System.Threading.Tasks;

namespace DeskPilot
{
    public sealed class LiveNetworkStatus
    {
        public bool Connected { get; set; }
        public bool IsWifi { get; set; }
        public string Name { get; set; }
        public string Detail { get; set; }
    }

    public sealed class LiveBluetoothStatus
    {
        public bool Supported { get; set; }
        public bool Enabled { get; set; }
        public string Detail { get; set; }
    }

    public sealed class LiveAudioState
    {
        public int VolumePercent { get; set; }
        public bool IsMuted { get; set; }
    }

    /// <summary>
    /// Native Windows system control interop for the Dock Control Center:
    /// - CoreAudio master volume & mute (IAudioEndpointVolume COM)
    /// - Live Network / Wi-Fi SSID detection (NetworkInterface + Wlanapi.dll)
    /// - Live Bluetooth radio state detection (BluetoothAPIs.dll)
    /// - Real hardware monitor brightness via DDC/CI (dxva2.dll) for external desktop monitors
    /// Pure C# P/Invoke & COM, zero external NuGet dependencies, zero console windows.
    /// </summary>
    public static class SystemControlInterop
    {
        private static readonly Guid CLSID_MMDeviceEnumerator = new Guid("BCDE0395-E52F-467C-8E3D-C4579291692E");
        private static readonly Guid IID_IAudioEndpointVolume = new Guid("5CDF2C82-841E-4546-9722-0CF74078229A");
        private const uint CLSCTX_ALL = 23;
        private static readonly object _probeCacheLock = new object();
        private static LiveNetworkStatus _cachedNetStatus;
        private static LiveBluetoothStatus _cachedBtStatus;
        private static int _cachedBrightnessPercent = -2;
        private static long _probeCacheTicks;
        private static bool _hasProbeCache;
        private static int _pendingBrightness = -1;
        private static int _brightnessWriteInFlight;
        private static int _probeWarmupStarted;

        [ComImport]
        [Guid("A95664D2-9614-4F35-A746-DE8DB63617E6")]
        [InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        private interface IMMDeviceEnumerator
        {
            int EnumAudioEndpoints(int dataFlow, int dwStateMask, out IntPtr ppDevices);
            int GetDefaultAudioEndpoint(int dataFlow, int role, out IMMDevice ppEndpoint);
        }

        [ComImport]
        [Guid("D666063F-1587-4E43-81F1-B948E807363F")]
        [InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        private interface IMMDevice
        {
            int Activate(ref Guid iid, uint dwClsCtx, IntPtr pActivationParams, [MarshalAs(UnmanagedType.IUnknown)] out object ppInterface);
        }

        [ComImport]
        [Guid("5CDF2C82-841E-4546-9722-0CF74078229A")]
        [InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        private interface IAudioEndpointVolume
        {
            int RegisterControlChangeNotify(IntPtr pNotify);
            int UnregisterControlChangeNotify(IntPtr pNotify);
            int GetChannelCount(out uint pnChannelCount);
            int SetMasterVolumeLevel(float fLevelDB, Guid pguidEventContext);
            int SetMasterVolumeLevelScalar(float fLevel, Guid pguidEventContext);
            int GetMasterVolumeLevel(out float pfLevelDB);
            int GetMasterVolumeLevelScalar(out float pfLevel);
            int SetChannelVolumeLevel(uint nChannel, float fLevelDB, Guid pguidEventContext);
            int SetChannelVolumeLevelScalar(uint nChannel, float fLevel, Guid pguidEventContext);
            int GetChannelVolumeLevel(uint nChannel, out float pfLevelDB);
            int GetChannelVolumeLevelScalar(uint nChannel, out float pfLevel);
            int SetMute([MarshalAs(UnmanagedType.Bool)] bool bMute, Guid pguidEventContext);
            int GetMute([MarshalAs(UnmanagedType.Bool)] out bool pbMute);
        }

        // --- DDC/CI Monitor Brightness (dxva2.dll + user32.dll) ---
        private const uint MONITOR_DEFAULTTOPRIMARY = 1;

        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
        private struct PHYSICAL_MONITOR
        {
            public IntPtr hPhysicalMonitor;
            [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 128)]
            public string szPhysicalMonitorDescription;
        }

        [DllImport("user32.dll")]
        private static extern IntPtr MonitorFromPoint(POINT pt, uint dwFlags);

        [StructLayout(LayoutKind.Sequential)]
        private struct POINT { public int X; public int Y; }

        [DllImport("dxva2.dll", SetLastError = true)]
        private static extern bool GetNumberOfPhysicalMonitorsFromHMONITOR(IntPtr hMonitor, out uint pdwNumberOfPhysicalMonitors);

        [DllImport("dxva2.dll", SetLastError = true)]
        private static extern bool GetPhysicalMonitorsFromHMONITOR(IntPtr hMonitor, uint dwPhysicalMonitorArraySize, [Out] PHYSICAL_MONITOR[] pPhysicalMonitorArray);

        [DllImport("dxva2.dll", SetLastError = true)]
        private static extern bool GetMonitorBrightness(IntPtr hMonitor, out uint pdwMinimumBrightness, out uint pdwCurrentBrightness, out uint pdwMaximumBrightness);

        [DllImport("dxva2.dll", SetLastError = true)]
        private static extern bool SetMonitorBrightness(IntPtr hMonitor, uint dwNewBrightness);

        [DllImport("dxva2.dll", SetLastError = true)]
        private static extern bool DestroyPhysicalMonitors(uint dwPhysicalMonitorArraySize, PHYSICAL_MONITOR[] pPhysicalMonitorArray);

        // --- Bluetooth Radio Detection (BluetoothAPIs.dll) ---
        [StructLayout(LayoutKind.Sequential)]
        private struct BLUETOOTH_FIND_RADIO_PARAMS
        {
            public uint dwSize;
        }

        [DllImport("BluetoothAPIs.dll", SetLastError = true)]
        private static extern IntPtr BluetoothFindFirstRadio(ref BLUETOOTH_FIND_RADIO_PARAMS pbtfrp, out IntPtr phRadio);

        [DllImport("BluetoothAPIs.dll", SetLastError = true)]
        private static extern bool BluetoothFindRadioClose(IntPtr hFind);

        [DllImport("BluetoothAPIs.dll", SetLastError = true)]
        private static extern bool BluetoothIsConnectable(IntPtr hRadio);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool CloseHandle(IntPtr hObject);

        // --- Wi-Fi SSID Detection (wlanapi.dll) ---
        [DllImport("wlanapi.dll")]
        private static extern uint WlanOpenHandle(uint dwClientVersion, IntPtr pReserved, out uint pdwNegotiatedVersion, out IntPtr phClientHandle);

        [DllImport("wlanapi.dll")]
        private static extern uint WlanCloseHandle(IntPtr hClientHandle, IntPtr pReserved);

        [DllImport("wlanapi.dll")]
        private static extern uint WlanEnumInterfaces(IntPtr hClientHandle, IntPtr pReserved, out IntPtr ppInterfaceList);

        [DllImport("wlanapi.dll")]
        private static extern uint WlanQueryInterface(IntPtr hClientHandle, ref Guid pInterfaceGuid, int OpCode, IntPtr pReserved, out uint pdwDataSize, out IntPtr ppData, out int pWlanOpcodeValueType);

        [DllImport("wlanapi.dll")]
        private static extern void WlanFreeMemory(IntPtr pMemory);

        private const int WLAN_INTF_OPCODE_CURRENT_CONNECTION = 7;

        private static T WithEndpointVolume<T>(Func<IAudioEndpointVolume, T> work, T fallback)
        {
            IMMDeviceEnumerator en = null;
            IMMDevice dev = null;
            IAudioEndpointVolume vol = null;
            try
            {
                Type t = Type.GetTypeFromCLSID(CLSID_MMDeviceEnumerator);
                if (t == null) return fallback;
                en = (IMMDeviceEnumerator)Activator.CreateInstance(t);
                if (en.GetDefaultAudioEndpoint(0, 0, out dev) != 0 || dev == null) return fallback;
                Guid iid = IID_IAudioEndpointVolume;
                object obj;
                if (dev.Activate(ref iid, CLSCTX_ALL, IntPtr.Zero, out obj) != 0 || obj == null) return fallback;
                vol = (IAudioEndpointVolume)obj;
                return work(vol);
            }
            catch { return fallback; }
            finally
            {
                if (vol != null) try { Marshal.FinalReleaseComObject(vol); } catch (Exception diagEx) { DiagLog.Swallow("SystemControlInterop.WlanFreeMemory", diagEx); }
                if (dev != null) try { Marshal.FinalReleaseComObject(dev); } catch (Exception diagEx) { DiagLog.Swallow("SystemControlInterop.WlanFreeMemory", diagEx); }
                if (en != null) try { Marshal.FinalReleaseComObject(en); } catch (Exception diagEx) { DiagLog.Swallow("SystemControlInterop.WlanFreeMemory", diagEx); }
            }
        }

        public static LiveAudioState GetMasterAudioState()
        {
            return WithEndpointVolume(delegate(IAudioEndpointVolume v)
            {
                int vol = 50;
                float scalar;
                if (v.GetMasterVolumeLevelScalar(out scalar) == 0)
                    vol = Math.Max(0, Math.Min(100, (int)Math.Round(scalar * 100.0f)));
                bool muted = false;
                bool m;
                if (v.GetMute(out m) == 0)
                    muted = m;
                return new LiveAudioState { VolumePercent = vol, IsMuted = muted };
            }, new LiveAudioState { VolumePercent = 50, IsMuted = false });
        }

        public static void SetMasterVolumePercent(int percent, bool unmuteIfMuted = false)
        {
            float s = Math.Max(0, Math.Min(100, percent)) / 100.0f;
            WithEndpointVolume(delegate(IAudioEndpointVolume v)
            {
                if (unmuteIfMuted)
                    v.SetMute(false, Guid.Empty);
                v.SetMasterVolumeLevelScalar(s, Guid.Empty);
                return 0;
            }, 0);
        }

        public static void SetMasterMute(bool muted)
        {
            WithEndpointVolume(delegate(IAudioEndpointVolume v)
            {
                v.SetMute(muted, Guid.Empty);
                return 0;
            }, 0);
        }

        public static bool TryGetCachedControlSnapshot(out LiveNetworkStatus net, out LiveBluetoothStatus bt, out int brightnessPercent, out bool isFresh)
        {
            lock (_probeCacheLock)
            {
                if (!_hasProbeCache)
                {
                    net = null;
                    bt = null;
                    brightnessPercent = -2;
                    isFresh = false;
                    return false;
                }
                net = _cachedNetStatus;
                bt = _cachedBtStatus;
                brightnessPercent = _cachedBrightnessPercent;
                long elapsed = Stopwatch.GetTimestamp() - _probeCacheTicks;
                isFresh = elapsed >= 0 && elapsed < Stopwatch.Frequency * 10L;
                return true;
            }
        }

        public static void WarmupControlProbeCacheAsync()
        {
            lock (_probeCacheLock)
            {
                if (_hasProbeCache) return;
            }
            if (Interlocked.CompareExchange(ref _probeWarmupStarted, 1, 0) != 0)
                return;
            Task.Run(delegate
            {
                try
                {
                    LiveNetworkStatus net;
                    LiveBluetoothStatus bt;
                    int bright;
                    RefreshControlProbeCache(out net, out bt, out bright);
                }
                catch (Exception diagEx) { DiagLog.Swallow("SystemControlInterop.WarmupControlProbeCacheAsync", diagEx); }
                finally
                {
                    Interlocked.Exchange(ref _probeWarmupStarted, 0);
                }
            });
        }

        public static void RefreshControlProbeCache(out LiveNetworkStatus net, out LiveBluetoothStatus bt, out int brightnessPercent)
        {
            net = GetNetworkStatus();
            bt = GetBluetoothStatus();
            brightnessPercent = GetMonitorBrightnessPercent();
            lock (_probeCacheLock)
            {
                _cachedNetStatus = net;
                _cachedBtStatus = bt;
                _cachedBrightnessPercent = brightnessPercent;
                _probeCacheTicks = Stopwatch.GetTimestamp();
                _hasProbeCache = true;
            }
        }

        public static LiveNetworkStatus GetNetworkStatus()
        {
            var res = new LiveNetworkStatus { Connected = false, IsWifi = false, Name = "网络", Detail = "未连接" };
            try
            {
                string ssid = TryGetActiveWifiSsid();
                if (!string.IsNullOrWhiteSpace(ssid))
                {
                    res.Connected = true;
                    res.IsWifi = true;
                    res.Name = "Wi-Fi";
                    res.Detail = ssid;
                    return res;
                }

                NetworkInterface[] nics = NetworkInterface.GetAllNetworkInterfaces();
                NetworkInterface fallbackNic = null;
                for (int i = 0; i < nics.Length; i++)
                {
                    var nic = nics[i];
                    if (nic.OperationalStatus != OperationalStatus.Up) continue;
                    if (nic.NetworkInterfaceType == NetworkInterfaceType.Loopback || nic.NetworkInterfaceType == NetworkInterfaceType.Tunnel) continue;
                    string meta = ((nic.Name ?? "") + " " + (nic.Description ?? "")).ToLowerInvariant();
                    bool isVirtualOrTun = meta.IndexOf("virtual", StringComparison.Ordinal) >= 0
                        || meta.IndexOf("vmware", StringComparison.Ordinal) >= 0
                        || meta.IndexOf("hyper-v", StringComparison.Ordinal) >= 0
                        || meta.IndexOf("vethernet", StringComparison.Ordinal) >= 0
                        || meta.IndexOf("wintun", StringComparison.Ordinal) >= 0
                        || meta.IndexOf("tun", StringComparison.Ordinal) >= 0
                        || meta.IndexOf("tap-", StringComparison.Ordinal) >= 0
                        || meta.IndexOf("wireguard", StringComparison.Ordinal) >= 0
                        || meta.IndexOf("tailscale", StringComparison.Ordinal) >= 0
                        || meta.IndexOf("clash", StringComparison.Ordinal) >= 0
                        || meta.IndexOf("singbox", StringComparison.Ordinal) >= 0;
                    if (isVirtualOrTun)
                    {
                        if (fallbackNic == null) fallbackNic = nic;
                        continue;
                    }

                    res.Connected = true;
                    res.IsWifi = nic.NetworkInterfaceType == NetworkInterfaceType.Wireless80211;
                    res.Name = res.IsWifi ? "Wi-Fi" : "以太网";
                    res.Detail = string.IsNullOrWhiteSpace(nic.Name) ? "已连接" : (nic.Name + " · 已连接");
                    return res;
                }
                if (fallbackNic != null)
                {
                    res.Connected = true;
                    res.IsWifi = fallbackNic.NetworkInterfaceType == NetworkInterfaceType.Wireless80211;
                    res.Name = res.IsWifi ? "Wi-Fi" : "以太网";
                    res.Detail = string.IsNullOrWhiteSpace(fallbackNic.Name) ? "已连接" : (fallbackNic.Name + " · 已连接");
                    return res;
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("SystemControlInterop.GetNetworkStatus", diagEx); }
            return res;
        }

        private static string TryGetActiveWifiSsid()
        {
            IntPtr client = IntPtr.Zero;
            IntPtr listPtr = IntPtr.Zero;
            try
            {
                uint negVer;
                if (WlanOpenHandle(2, IntPtr.Zero, out negVer, out client) != 0 || client == IntPtr.Zero) return null;
                if (WlanEnumInterfaces(client, IntPtr.Zero, out listPtr) != 0 || listPtr == IntPtr.Zero) return null;

                int count = Marshal.ReadInt32(listPtr, 0);
                // WLAN_INTERFACE_INFO_LIST: dwNumberOfItems (4) + dwIndex (4) + array of WLAN_INTERFACE_INFO (Guid 16 + WCHAR[256] 512 + State 4 = 532 bytes each)
                for (int i = 0; i < count; i++)
                {
                    IntPtr itemPtr = new IntPtr(listPtr.ToInt64() + 8 + i * 532);
                    byte[] guidBytes = new byte[16];
                    Marshal.Copy(itemPtr, guidBytes, 0, 16);
                    Guid ifaceGuid = new Guid(guidBytes);
                    int state = Marshal.ReadInt32(itemPtr, 16 + 512);
                    if (state != 1) continue; // 1 = wlan_interface_state_connected

                    uint dataSize;
                    IntPtr dataPtr;
                    int valType;
                    if (WlanQueryInterface(client, ref ifaceGuid, WLAN_INTF_OPCODE_CURRENT_CONNECTION, IntPtr.Zero, out dataSize, out dataPtr, out valType) == 0 && dataPtr != IntPtr.Zero)
                    {
                        try
                        {
                            // WLAN_CONNECTION_ATTRIBUTES: isState(4) + wlanConnectionMode(4) + strProfileName(512) + dot11Ssid(uSSIDLength 4 + ucSSID[32])
                            int ssidOffset = 4 + 4 + 512;
                            if (dataSize >= ssidOffset + 36)
                            {
                                int ssidLen = Marshal.ReadInt32(dataPtr, ssidOffset);
                                if (ssidLen > 0 && ssidLen <= 32)
                                {
                                    byte[] ssidBytes = new byte[ssidLen];
                                    Marshal.Copy(new IntPtr(dataPtr.ToInt64() + ssidOffset + 4), ssidBytes, 0, ssidLen);
                                    return System.Text.Encoding.UTF8.GetString(ssidBytes).Trim('\0').Trim();
                                }
                            }
                        }
                        finally { WlanFreeMemory(dataPtr); }
                    }
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("SystemControlInterop.TryGetActiveWifiSsid", diagEx); }
            finally
            {
                if (listPtr != IntPtr.Zero) try { WlanFreeMemory(listPtr); } catch (Exception diagEx) { DiagLog.Swallow("SystemControlInterop.TryGetActiveWifiSsid", diagEx); }
                if (client != IntPtr.Zero) try { WlanCloseHandle(client, IntPtr.Zero); } catch (Exception diagEx) { DiagLog.Swallow("SystemControlInterop.TryGetActiveWifiSsid", diagEx); }
            }
            return null;
        }

        public static LiveBluetoothStatus GetBluetoothStatus()
        {
            var res = new LiveBluetoothStatus { Supported = false, Enabled = false, Detail = "未检测到适配器" };
            IntPtr hFind = IntPtr.Zero;
            IntPtr hRadio = IntPtr.Zero;
            try
            {
                var p = new BLUETOOTH_FIND_RADIO_PARAMS { dwSize = (uint)Marshal.SizeOf(typeof(BLUETOOTH_FIND_RADIO_PARAMS)) };
                hFind = BluetoothFindFirstRadio(ref p, out hRadio);
                if (hFind != IntPtr.Zero && hRadio != IntPtr.Zero)
                {
                    res.Supported = true;
                    res.Enabled = BluetoothIsConnectable(hRadio);
                    res.Detail = res.Enabled ? "已开启" : "已关闭";
                }
            }
            catch (Exception diagEx) { DiagLog.Swallow("SystemControlInterop.GetBluetoothStatus", diagEx); }
            finally
            {
                if (hRadio != IntPtr.Zero) try { CloseHandle(hRadio); } catch (Exception diagEx) { DiagLog.Swallow("SystemControlInterop.GetBluetoothStatus", diagEx); }
                if (hFind != IntPtr.Zero) try { BluetoothFindRadioClose(hFind); } catch (Exception diagEx) { DiagLog.Swallow("SystemControlInterop.GetBluetoothStatus", diagEx); }
            }
            return res;
        }

        /// <summary>
        /// Reads real primary monitor brightness via DDC/CI (dxva2.dll). Returns -1 if unsupported by monitor hardware.
        /// </summary>
        public static int GetMonitorBrightnessPercent()
        {
            try
            {
                IntPtr hMon = MonitorFromPoint(new POINT { X = 10, Y = 10 }, MONITOR_DEFAULTTOPRIMARY);
                if (hMon == IntPtr.Zero) return -1;
                uint count;
                if (!GetNumberOfPhysicalMonitorsFromHMONITOR(hMon, out count) || count == 0) return -1;
                var arr = new PHYSICAL_MONITOR[count];
                if (!GetPhysicalMonitorsFromHMONITOR(hMon, count, arr)) return -1;
                try
                {
                    uint minB, curB, maxB;
                    if (GetMonitorBrightness(arr[0].hPhysicalMonitor, out minB, out curB, out maxB) && maxB > minB)
                    {
                        return (int)Math.Round(((double)(curB - minB) / (maxB - minB)) * 100.0);
                    }
                }
                finally { DestroyPhysicalMonitors(count, arr); }
            }
            catch (Exception diagEx) { DiagLog.Swallow("SystemControlInterop.GetMonitorBrightnessPercent", diagEx); }
            return -1;
        }

        public static void QueueSetMonitorBrightnessPercent(int percent)
        {
            int clamped = Math.Max(0, Math.Min(100, percent));
            lock (_probeCacheLock)
            {
                if (_cachedBrightnessPercent >= 0) _cachedBrightnessPercent = clamped;
            }
            Interlocked.Exchange(ref _pendingBrightness, clamped);
            if (Interlocked.CompareExchange(ref _brightnessWriteInFlight, 1, 0) != 0)
                return;

            Task.Run(delegate
            {
                try
                {
                    while (true)
                    {
                        int target = Interlocked.Exchange(ref _pendingBrightness, -1);
                        if (target < 0) break;
                        SetMonitorBrightnessPercent(target);
                    }
                }
                catch (Exception diagEx) { DiagLog.Swallow("SystemControlInterop.QueueSetMonitorBrightnessPercent", diagEx); }
                finally
                {
                    Interlocked.Exchange(ref _brightnessWriteInFlight, 0);
                    if (Volatile.Read(ref _pendingBrightness) >= 0)
                    {
                        QueueSetMonitorBrightnessPercent(Interlocked.Exchange(ref _pendingBrightness, -1));
                    }
                }
            });
        }

        public static bool SetMonitorBrightnessPercent(int percent)
        {
            int clamped = Math.Max(0, Math.Min(100, percent));
            try
            {
                IntPtr hMon = MonitorFromPoint(new POINT { X = 10, Y = 10 }, MONITOR_DEFAULTTOPRIMARY);
                if (hMon == IntPtr.Zero) return false;
                uint count;
                if (!GetNumberOfPhysicalMonitorsFromHMONITOR(hMon, out count) || count == 0) return false;
                var arr = new PHYSICAL_MONITOR[count];
                if (!GetPhysicalMonitorsFromHMONITOR(hMon, count, arr)) return false;
                try
                {
                    uint minB, curB, maxB;
                    if (GetMonitorBrightness(arr[0].hPhysicalMonitor, out minB, out curB, out maxB) && maxB > minB)
                    {
                        uint target = minB + (uint)Math.Round(((double)clamped / 100.0) * (maxB - minB));
                        return SetMonitorBrightness(arr[0].hPhysicalMonitor, target);
                    }
                }
                finally { DestroyPhysicalMonitors(count, arr); }
            }
            catch (Exception diagEx) { DiagLog.Swallow("SystemControlInterop.SetMonitorBrightnessPercent", diagEx); }
            return false;
        }

        public static void OpenNetworkFlyout()
        {
            try
            {
                Process.Start(new ProcessStartInfo("explorer.exe", "ms-availablenetworks:") { UseShellExecute = true });
            }
            catch
            {
                OpenSettingsUri("ms-settings:network-wifi");
            }
        }

        public static void OpenSettingsUri(string uri)
        {
            try { Process.Start(new ProcessStartInfo(uri) { UseShellExecute = true }); } catch (Exception diagEx) { DiagLog.Swallow("SystemControlInterop.OpenSettingsUri", diagEx); }
        }
    }
}
