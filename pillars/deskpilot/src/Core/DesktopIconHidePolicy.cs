#nullable enable
using System;

namespace DeskPilot
{
    public enum DesktopHideAction
    {
        None = 0,
        HideManually = 1,
        ShowManually = 2,
        HideAutomatically = 3,
        RestoreAutomatically = 4,
        RestoreOnStop = 5
    }

    public struct DesktopHideObservation
    {
        public bool DesktopAvailable;
        public bool IconsCurrentlyVisible;
        public bool FullscreenOrCovered;
        public long NowMs;
        public long LastInputMs;
    }

    /// <summary>
    /// Pure, Win32-free state machine governing desktop double-click icon hiding and optional idle auto-hide.
    /// Guarantees:
    /// - Fullscreen / covered desktops never trigger idle auto-hide
    /// - Manual double-click hide stays hidden until explicitly toggled back or stopped
    /// - Idle auto-hide restores immediately on desktop input
    /// - Stop/exit always requests restoration if this policy hid the desktop icons
    /// </summary>
    public sealed class DesktopIconHidePolicy
    {
        private bool _enabled;
        private bool _doubleClickToggle;
        private bool _autoHideIdle;
        private int _idleDelayMs;
        private bool _showOnInput;

        private bool _hiddenByManual;
        private bool _hiddenByAuto;
        private long _hiddenAtMs;

        public bool IsHiddenByPolicy { get { return _hiddenByManual || _hiddenByAuto; } }
        public bool IsHiddenManually { get { return _hiddenByManual; } }
        public bool IsAutoHidden { get { return _hiddenByAuto; } }

        public DesktopIconHidePolicy()
        {
            _idleDelayMs = 12000;
            _doubleClickToggle = true;
            _showOnInput = true;
        }

        public void Configure(DesktopQuickHideConfig? cfg)
        {
            if (cfg == null)
            {
                _enabled = false;
                _doubleClickToggle = false;
                _autoHideIdle = false;
                _idleDelayMs = 12000;
                _showOnInput = true;
                return;
            }
            _enabled = cfg.Enabled;
            _doubleClickToggle = cfg.DoubleClickDesktopToToggle;
            _autoHideIdle = cfg.AutoHideIdleEnabled;
            int sec = Math.Max(3, Math.Min(600, cfg.AutoHideDelaySeconds));
            _idleDelayMs = sec * 1000;
            _showOnInput = cfg.ShowOnDesktopInput;
        }

        public DesktopHideAction OnEmptyDesktopDoubleClick(DesktopHideObservation obs)
        {
            if (!_enabled || !_doubleClickToggle || !obs.DesktopAvailable)
                return DesktopHideAction.None;

            if (!obs.IconsCurrentlyVisible || _hiddenByManual || _hiddenByAuto)
                return DesktopHideAction.ShowManually;

            return DesktopHideAction.HideManually;
        }

        public DesktopHideAction OnManualToggleCommand(DesktopHideObservation obs)
        {
            if (!obs.DesktopAvailable) return DesktopHideAction.None;
            if (!obs.IconsCurrentlyVisible || _hiddenByManual || _hiddenByAuto)
                return DesktopHideAction.ShowManually;
            return DesktopHideAction.HideManually;
        }

        public DesktopHideAction OnDesktopInput(DesktopHideObservation obs)
        {
            if (!_enabled || !_hiddenByAuto || !_showOnInput)
                return DesktopHideAction.None;
            // Small 350ms grace after auto-hide so residual input doesn't immediately bounce
            if (obs.NowMs - _hiddenAtMs < 350)
                return DesktopHideAction.None;
            return DesktopHideAction.RestoreAutomatically;
        }

        public DesktopHideAction OnIdleTick(DesktopHideObservation obs)
        {
            if (!_enabled || !_autoHideIdle || !obs.DesktopAvailable)
                return DesktopHideAction.None;
            if (_hiddenByManual || _hiddenByAuto || !obs.IconsCurrentlyVisible)
                return DesktopHideAction.None;
            if (obs.FullscreenOrCovered)
                return DesktopHideAction.None;

            long idleElapsed = obs.NowMs - obs.LastInputMs;
            if (idleElapsed >= _idleDelayMs)
                return DesktopHideAction.HideAutomatically;

            return DesktopHideAction.None;
        }

        public DesktopHideAction OnStop(DesktopHideObservation obs)
        {
            if (_hiddenByManual || _hiddenByAuto)
                return DesktopHideAction.RestoreOnStop;
            return DesktopHideAction.None;
        }

        public void Confirm(DesktopHideAction action, long nowMs)
        {
            switch (action)
            {
                case DesktopHideAction.HideManually:
                    _hiddenByManual = true;
                    _hiddenByAuto = false;
                    _hiddenAtMs = nowMs;
                    break;
                case DesktopHideAction.HideAutomatically:
                    _hiddenByAuto = true;
                    _hiddenByManual = false;
                    _hiddenAtMs = nowMs;
                    break;
                case DesktopHideAction.ShowManually:
                case DesktopHideAction.RestoreAutomatically:
                case DesktopHideAction.RestoreOnStop:
                    _hiddenByManual = false;
                    _hiddenByAuto = false;
                    _hiddenAtMs = 0;
                    break;
            }
        }
    }
}
