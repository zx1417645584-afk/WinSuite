//! Pure, deterministic state machine guaranteeing 100% reversible native `SysListView32` hiding.

/// Pure, deterministic state machine guaranteeing 100% reversible native `SysListView32` hiding.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NativeIconReversibilityState {
    /// True iff 3D Spatial Icon Zones hid native desktop icons and owns restoring them.
    pub spatial_zones_hid_native_icons: bool,
}

/// Concrete OS action requested by [`NativeIconReversibilityState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeIconAction {
    NoChange,
    HideNativeIcons,
    RestoreNativeIcons,
}

impl NativeIconReversibilityState {
    /// Reconciles native `SysListView32` visibility during `sync_native_overlays`.
    ///
    /// - When 3D spatial icon zones are active (`spatial_active && overlays_visible`):
    ///   hides native icons only if currently visible (recording ownership) or re-hides if
    ///   Explorer recreated `SysListView32` visible while we already own hiding.
    /// - When 3D spatial icon zones become inactive (`!spatial_active`):
    ///   immediately requests `RestoreNativeIcons` if we hid them and QuickHide is not active
    ///   (`overlays_visible == true`).
    /// - When QuickHide hid desktop overlays (`!overlays_visible`):
    ///   leaves native icons hidden and preserves ownership if spatial zones remain active.
    pub fn reconcile_on_sync(
        &mut self,
        spatial_active: bool,
        overlays_visible: bool,
        native_currently_visible: bool,
    ) -> NativeIconAction {
        if spatial_active && overlays_visible {
            if !self.spatial_zones_hid_native_icons {
                if native_currently_visible {
                    self.spatial_zones_hid_native_icons = true;
                    NativeIconAction::HideNativeIcons
                } else {
                    NativeIconAction::NoChange
                }
            } else if native_currently_visible {
                NativeIconAction::HideNativeIcons
            } else {
                NativeIconAction::NoChange
            }
        } else if !spatial_active {
            if self.spatial_zones_hid_native_icons {
                self.spatial_zones_hid_native_icons = false;
                if overlays_visible {
                    NativeIconAction::RestoreNativeIcons
                } else {
                    NativeIconAction::NoChange
                }
            } else {
                NativeIconAction::NoChange
            }
        } else {
            // spatial_active && !overlays_visible (QuickHide is hiding desktop overlays)
            NativeIconAction::NoChange
        }
    }

    /// Determines the effective current visibility for QuickHide toggle / idle-hide checks.
    ///
    /// When 3D Bento spatial zones are active (or own native icon hiding), visibility ALWAYS
    /// tracks `overlays_visible` and NEVER `native_currently_visible` (which is intentionally
    /// `false` while 3D zones own desktop icons).
    pub fn effective_quick_hide_visible(
        &self,
        spatial_active: bool,
        overlays_visible: bool,
        native_currently_visible: bool,
    ) -> bool {
        if spatial_active || self.spatial_zones_hid_native_icons {
            overlays_visible
        } else {
            native_currently_visible
        }
    }

    /// Computes `(native_icon_action, effective_affect_overlays)` for a QuickHide visibility
    /// transition to `target_vis`.
    ///
    /// - When `spatial_active || self.spatial_zones_hid_native_icons`:
    ///   - NEVER returns `NativeIconAction::RestoreNativeIcons` (prevents duplicate native icons
    ///     from appearing over/behind active 3D Bento cards).
    ///   - If `native_currently_visible` is somehow `true` (e.g. Explorer restart or external
    ///     toggle), forces `NativeIconAction::HideNativeIcons` and records ownership.
    ///   - Always toggles overlays (`effective_affect_overlays = true`) when `spatial_active`,
    ///     regardless of `hide_zone_frames_too`, because 3D Bento cards ARE the desktop icons.
    /// - Otherwise (classic 2D mode): toggles native icons to `target_vis` and respects `affect_zones`.
    pub fn reconcile_on_quick_hide(
        &mut self,
        spatial_active: bool,
        target_vis: bool,
        affect_zones: bool,
        native_currently_visible: bool,
    ) -> (NativeIconAction, bool) {
        if spatial_active || self.spatial_zones_hid_native_icons {
            let native_action = if native_currently_visible {
                self.spatial_zones_hid_native_icons = true;
                NativeIconAction::HideNativeIcons
            } else {
                NativeIconAction::NoChange
            };
            let effective_affect = spatial_active || affect_zones;
            (native_action, effective_affect)
        } else {
            let native_action = if target_vis {
                NativeIconAction::RestoreNativeIcons
            } else {
                NativeIconAction::HideNativeIcons
            };
            (native_action, affect_zones)
        }
    }

    /// Reconciles native `SysListView32` restoration on host shutdown (`WM_CLOSE`/`WM_DESTROY`).
    pub fn on_shutdown(&mut self) -> NativeIconAction {
        if self.spatial_zones_hid_native_icons {
            self.spatial_zones_hid_native_icons = false;
            NativeIconAction::RestoreNativeIcons
        } else {
            NativeIconAction::NoChange
        }
    }
}
