using System;
using System.Runtime.InteropServices;
using System.Threading;

namespace DeskPilot
{
    /// <summary>
    /// Zero-dependency pure C# WASAPI Loopback + Radix-2 FFT audio spectrum engine.
    /// Guarantees:
    /// - Background capture thread only runs while started and NOT suspended
    /// - Automatically detects silence (>500ms near-zero RMS) and signals IsSilent so UI stops rendering (0% GPU/CPU)
    /// - Never depends on NAudio or external native DLLs
    /// </summary>
    public sealed class AudioSpectrumEngine : IDisposable
    {
        private const int FFT_SIZE = 256;
        private const uint AUDCLNT_SHAREMODE_SHARED = 0;
        private const uint AUDCLNT_STREAMFLAGS_LOOPBACK = 0x00020000;
        private const uint CLSCTX_ALL = 23;
        private const int eRender = 0;
        private const int eConsole = 0;
        private const int AUDCLNT_BUFFERFLAGS_SILENT = 0x2;

        private static readonly Guid CLSID_MMDeviceEnumerator = new Guid("BCDE0395-E52F-467C-8E3D-C4579291692E");
        private static readonly Guid IID_IAudioClient = new Guid("1CB9AD4C-DBFA-4C32-B178-C2F568A703B2");
        private static readonly Guid IID_IAudioCaptureClient = new Guid("C8ADBD64-E71E-48A0-A4DE-185C395CD317");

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
        [Guid("1CB9AD4C-DBFA-4C32-B178-C2F568A703B2")]
        [InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        private interface IAudioClient
        {
            int Initialize(uint shareMode, uint streamFlags, long hnsBufferDuration, long hnsPeriodicity, IntPtr pFormat, IntPtr audioSessionGuid);
            int GetBufferSize(out uint pNumBufferFrames);
            int GetStreamLatency(out long phnsLatency);
            int GetCurrentPadding(out uint pNumPaddingFrames);
            int IsFormatSupported(uint shareMode, IntPtr pFormat, out IntPtr ppClosestMatch);
            int GetMixFormat(out IntPtr ppDeviceFormat);
            int GetDevicePeriod(out long phnsDefaultDevicePeriod, out long phnsMinimumDevicePeriod);
            int Start();
            int Stop();
            int Reset();
            int SetEventHandle(IntPtr eventHandle);
            int GetService(ref Guid riid, [MarshalAs(UnmanagedType.IUnknown)] out object ppv);
        }

        [ComImport]
        [Guid("C8ADBD64-E71E-48A0-A4DE-185C395CD317")]
        [InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        private interface IAudioCaptureClient
        {
            int GetBuffer(out IntPtr ppData, out uint pNumFramesToRead, out uint pdwFlags, out ulong pu64DevicePosition, out ulong pu64QpcPosition);
            int ReleaseBuffer(uint numFramesRead);
            int GetNextPacketSize(out uint pNumFramesInNextPacket);
        }

        [StructLayout(LayoutKind.Sequential, Pack = 1)]
        private struct WAVEFORMATEX
        {
            public ushort wFormatTag;
            public ushort nChannels;
            public uint nSamplesPerSec;
            public uint nAvgBytesPerSec;
            public ushort nBlockAlign;
            public ushort wBitsPerSample;
            public ushort cbSize;
        }

        private readonly object _lock = new object();
        private readonly float[] _bars;
        private readonly float[] _ring = new float[FFT_SIZE];
        private int _ringPos;
        private Thread _thread;
        private volatile bool _running;
        private volatile bool _suspended;
        private volatile bool _silent = true;
        private volatile bool _disposed;
        private int _barCount;
        private long _lastActiveTick;

        public bool IsSilent { get { return _silent; } }
        public int BarCount { get { return _barCount; } }

        public AudioSpectrumEngine(int barCount)
        {
            _barCount = Math.Max(8, Math.Min(64, barCount));
            _bars = new float[_barCount];
        }

        public void SetBarCount(int barCount)
        {
            int clamped = Math.Max(8, Math.Min(64, barCount));
            lock (_lock)
            {
                _barCount = clamped;
            }
        }

        public void Start()
        {
            if (_disposed || _running) return;
            _running = true;
            _suspended = false;
            _thread = new Thread(CaptureLoop)
            {
                IsBackground = true,
                Name = "DeskPilot.AudioSpectrum"
            };
            _thread.SetApartmentState(ApartmentState.MTA);
            _thread.Start();
        }

        public void SetSuspended(bool suspended)
        {
            _suspended = suspended;
            if (suspended)
            {
                _silent = true;
                lock (_lock)
                {
                    Array.Clear(_bars, 0, _bars.Length);
                }
            }
        }

        public void CopyBars(float[] dest)
        {
            if (dest == null) return;
            lock (_lock)
            {
                int n = Math.Min(dest.Length, _bars.Length);
                for (int i = 0; i < n; i++) dest[i] = _bars[i];
            }
        }

        /// <summary>
        /// Pure C# Radix-2 Cooley-Tukey FFT + logarithmic frequency binning (unit-testable without audio hardware).
        /// </summary>
        public static void ComputeSpectrumBins(float[] monoSamples, float[] outputBars)
        {
            if (monoSamples == null || outputBars == null || outputBars.Length == 0) return;
            int n = FFT_SIZE;
            double[] re = new double[n];
            double[] im = new double[n];

            int count = Math.Min(n, monoSamples.Length);
            for (int i = 0; i < count; i++)
            {
                // Hann window to eliminate spectral leakage
                double w = 0.5 * (1.0 - Math.Cos(2.0 * Math.PI * i / (n - 1)));
                re[i] = monoSamples[i] * w;
            }

            // Bit-reversal permutation
            int j = 0;
            for (int i = 1; i < n; i++)
            {
                int bit = n >> 1;
                while ((j & bit) != 0)
                {
                    j ^= bit;
                    bit >>= 1;
                }
                j ^= bit;
                if (i < j)
                {
                    double tr = re[i]; re[i] = re[j]; re[j] = tr;
                }
            }

            // Butterfly stages
            for (int len = 2; len <= n; len <<= 1)
            {
                double ang = -2.0 * Math.PI / len;
                double wLenRe = Math.Cos(ang);
                double wLenIm = Math.Sin(ang);
                for (int i = 0; i < n; i += len)
                {
                    double wRe = 1.0, wIm = 0.0;
                    int half = len >> 1;
                    for (int k = 0; k < half; k++)
                    {
                        double uRe = re[i + k];
                        double uIm = im[i + k];
                        double vRe = re[i + k + half] * wRe - im[i + k + half] * wIm;
                        double vIm = re[i + k + half] * wIm + im[i + k + half] * wRe;
                        re[i + k] = uRe + vRe;
                        im[i + k] = uIm + vIm;
                        re[i + k + half] = uRe - vRe;
                        im[i + k + half] = uIm - vIm;
                        double nextWRe = wRe * wLenRe - wIm * wLenIm;
                        wIm = wRe * wLenIm + wIm * wLenRe;
                        wRe = nextWRe;
                    }
                }
            }

            int halfN = n / 2;
            int bars = outputBars.Length;
            for (int b = 0; b < bars; b++)
            {
                double t0 = (double)b / bars;
                double t1 = (double)(b + 1) / bars;
                // Quasi-logarithmic bin mapping so bass & vocals look balanced
                int binStart = 1 + (int)Math.Floor(Math.Pow(t0, 1.45) * (halfN - 2));
                int binEnd = 1 + (int)Math.Ceiling(Math.Pow(t1, 1.45) * (halfN - 2));
                if (binEnd <= binStart) binEnd = binStart + 1;
                if (binEnd > halfN) binEnd = halfN;

                double peak = 0.0;
                for (int bin = binStart; bin < binEnd; bin++)
                {
                    double mag = Math.Sqrt(re[bin] * re[bin] + im[bin] * im[bin]) / (n * 0.25);
                    if (mag > peak) peak = mag;
                }
                // Gentle log-compression to [0, 1]
                double val = Math.Log(1.0 + peak * 14.0) / Math.Log(15.0);
                if (val < 0.0) val = 0.0;
                if (val > 1.0) val = 1.0;
                outputBars[b] = (float)val;
            }
        }

        private void CaptureLoop()
        {
            while (_running && !_disposed)
            {
                if (_suspended)
                {
                    Thread.Sleep(250);
                    continue;
                }

                IMMDeviceEnumerator enumerator = null;
                IMMDevice device = null;
                IAudioClient client = null;
                IAudioCaptureClient capture = null;
                IntPtr formatPtr = IntPtr.Zero;

                try
                {
                    Type enumType = Type.GetTypeFromCLSID(CLSID_MMDeviceEnumerator);
                    if (enumType == null) { Thread.Sleep(1500); continue; }
                    enumerator = (IMMDeviceEnumerator)Activator.CreateInstance(enumType);
                    if (enumerator.GetDefaultAudioEndpoint(eRender, eConsole, out device) != 0 || device == null)
                    {
                        Thread.Sleep(1500);
                        continue;
                    }

                    Guid iidClient = IID_IAudioClient;
                    object clientObj;
                    if (device.Activate(ref iidClient, CLSCTX_ALL, IntPtr.Zero, out clientObj) != 0 || clientObj == null)
                    {
                        Thread.Sleep(1500);
                        continue;
                    }
                    client = (IAudioClient)clientObj;

                    if (client.GetMixFormat(out formatPtr) != 0 || formatPtr == IntPtr.Zero)
                    {
                        Thread.Sleep(1500);
                        continue;
                    }
                    var fmt = (WAVEFORMATEX)Marshal.PtrToStructure(formatPtr, typeof(WAVEFORMATEX));
                    int channels = Math.Max(1, (int)fmt.nChannels);
                    int bitsPerSample = Math.Max(8, (int)fmt.wBitsPerSample);
                    bool isFloat = (fmt.wFormatTag == 3) || (fmt.wFormatTag == 0xFFFE && bitsPerSample == 32);

                    // 40ms shared loopback buffer
                    if (client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK, 400000, 0, formatPtr, IntPtr.Zero) != 0)
                    {
                        Thread.Sleep(1500);
                        continue;
                    }

                    Guid iidCap = IID_IAudioCaptureClient;
                    object capObj;
                    if (client.GetService(ref iidCap, out capObj) != 0 || capObj == null)
                    {
                        Thread.Sleep(1500);
                        continue;
                    }
                    capture = (IAudioCaptureClient)capObj;

                    if (client.Start() != 0)
                    {
                        Thread.Sleep(1500);
                        continue;
                    }

                    float[] ordered = new float[FFT_SIZE];
                    float[] computed = new float[_bars.Length];

                    while (_running && !_disposed && !_suspended)
                    {
                        uint packetLen;
                        if (capture.GetNextPacketSize(out packetLen) != 0) break;

                        bool gotSignal = false;
                        while (packetLen > 0 && _running && !_suspended)
                        {
                            IntPtr dataPtr;
                            uint framesRead, flags;
                            ulong devPos, qpcPos;
                            if (capture.GetBuffer(out dataPtr, out framesRead, out flags, out devPos, out qpcPos) != 0)
                                break;

                            try
                            {
                                bool silentFlag = (flags & AUDCLNT_BUFFERFLAGS_SILENT) != 0 || dataPtr == IntPtr.Zero;
                                if (!silentFlag && framesRead > 0)
                                {
                                    int bytesPerFrame = Math.Max(1, (int)fmt.nBlockAlign);
                                    int maxBytes = (int)Math.Min((long)framesRead * bytesPerFrame, 65536);
                                    byte[] raw = new byte[maxBytes];
                                    Marshal.Copy(dataPtr, raw, 0, maxBytes);

                                    int frames = maxBytes / bytesPerFrame;
                                    double sumSq = 0.0;
                                    for (int f = 0; f < frames; f++)
                                    {
                                        float sample = 0f;
                                        int off = f * bytesPerFrame;
                                        if (isFloat && bitsPerSample == 32 && off + 4 <= maxBytes)
                                        {
                                            float acc = 0f;
                                            int chToRead = Math.Min(channels, 2);
                                            for (int c = 0; c < chToRead; c++)
                                                acc += BitConverter.ToSingle(raw, off + c * 4);
                                            sample = acc / chToRead;
                                        }
                                        else if (bitsPerSample == 16 && off + 2 <= maxBytes)
                                        {
                                            sample = BitConverter.ToInt16(raw, off) / 32768f;
                                        }
                                        sumSq += sample * sample;
                                        _ring[_ringPos] = sample;
                                        _ringPos = (_ringPos + 1) & (FFT_SIZE - 1);
                                    }
                                    if (frames > 0 && (sumSq / frames) > 1e-7)
                                        gotSignal = true;
                                }
                            }
                            finally
                            {
                                capture.ReleaseBuffer(framesRead);
                            }

                            if (capture.GetNextPacketSize(out packetLen) != 0) break;
                        }

                        long now = Environment.TickCount & 0x7FFFFFFF;
                        if (gotSignal)
                        {
                            _lastActiveTick = now;
                            _silent = false;
                            for (int i = 0; i < FFT_SIZE; i++)
                                ordered[i] = _ring[(_ringPos + i) & (FFT_SIZE - 1)];

                            int targetBars;
                            lock (_lock) { targetBars = _barCount; }
                            if (computed.Length != targetBars) computed = new float[targetBars];
                            ComputeSpectrumBins(ordered, computed);

                            lock (_lock)
                            {
                                int n = Math.Min(_bars.Length, computed.Length);
                                for (int i = 0; i < n; i++)
                                    _bars[i] = _bars[i] * 0.45f + computed[i] * 0.55f;
                            }
                        }
                        else
                        {
                            bool shouldSleep = (now - _lastActiveTick) > 550;
                            if (shouldSleep)
                            {
                                _silent = true;
                                lock (_lock) { Array.Clear(_bars, 0, _bars.Length); }
                            }
                            else
                            {
                                lock (_lock)
                                {
                                    for (int i = 0; i < _bars.Length; i++)
                                        _bars[i] *= 0.80f;
                                }
                            }
                        }

                        Thread.Sleep(_silent ? 140 : 28);
                    }
                }
                catch
                {
                    Thread.Sleep(1200);
                }
                finally
                {
                    try { if (client != null) client.Stop(); } catch (Exception diagEx) { DiagLog.Swallow("AudioSpectrumEngine.CaptureLoop", diagEx); }
                    if (formatPtr != IntPtr.Zero) try { Marshal.FreeCoTaskMem(formatPtr); } catch (Exception diagEx) { DiagLog.Swallow("AudioSpectrumEngine.CaptureLoop", diagEx); }
                    if (capture != null) try { Marshal.FinalReleaseComObject(capture); } catch (Exception diagEx) { DiagLog.Swallow("AudioSpectrumEngine.CaptureLoop", diagEx); }
                    if (client != null) try { Marshal.FinalReleaseComObject(client); } catch (Exception diagEx) { DiagLog.Swallow("AudioSpectrumEngine.CaptureLoop", diagEx); }
                    if (device != null) try { Marshal.FinalReleaseComObject(device); } catch (Exception diagEx) { DiagLog.Swallow("AudioSpectrumEngine.CaptureLoop", diagEx); }
                    if (enumerator != null) try { Marshal.FinalReleaseComObject(enumerator); } catch (Exception diagEx) { DiagLog.Swallow("AudioSpectrumEngine.CaptureLoop", diagEx); }
                }
            }
        }

        public void Dispose()
        {
            if (_disposed) return;
            _disposed = true;
            _running = false;
            _suspended = true;
            try
            {
                if (_thread != null && _thread.IsAlive)
                    _thread.Join(350);
            }
            catch (Exception diagEx) { DiagLog.Swallow("AudioSpectrumEngine.Dispose", diagEx); }
        }
    }
}
