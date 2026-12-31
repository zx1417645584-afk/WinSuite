//! 5-Zone 3D Spatial Fold perspective engine & Luce Desk optical Prismatic Rim evaluator.
//!
//! Designed for museum-grade physical optics:
//! - Left-handed screen-space 3D perspective fold (`X` right, `Y` down, `+Z` into screen)
//!   using DirectComposition row-vector `Matrix4x4` convention (`v' = [x, y, z, 1] * M`).
//! - Exact 3×3 homography inverse (`unproject_point_2d`) for pixel-accurate hit-testing on
//!   3D-tilted widgets without any visual/click offset.
//! - Angle-driven directional prismatic dispersion (`eval_prismatic_rim`) with ~40–50% clean
//!   silver-white crystal whitespace, dark-background glow attenuation, and bright-background
//!   subtractive cut-crystal tinting.

use std::f32::consts::TAU;

use windows_numerics::Matrix4x4;

/// Spatial fold behavior across the desktop work area.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SpatialFoldMode {
    /// Smooth 5-zone adaptive fold with a serene flat deadzone at screen center.
    #[default]
    Adaptive,
    /// Tri-fold wings: unified left/right wing yaw with gentle top/bottom corner pitch.
    Trifold,
}

impl SpatialFoldMode {
    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "trifold" | "tri_fold" | "tri-fold" | "wings" | "three_fold" => Self::Trifold,
            _ => Self::Adaptive,
        }
    }
}

/// Configuration for 3D spatial fold & optical prismatic rim.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpatialFoldConfig {
    pub enabled: bool,
    pub mode: SpatialFoldMode,
    pub max_angle_deg: f32,
    pub hover_flatten: bool,
    pub prismatic_rim_intensity: f32,
}

impl Default for SpatialFoldConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            mode: SpatialFoldMode::Adaptive,
            max_angle_deg: 10.0,
            hover_flatten: true,
            prismatic_rim_intensity: 0.78,
        }
    }
}

/// Computed 3D spatial pose for a single widget or zone card on the desktop.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SpatialPose {
    pub yaw_deg: f32,
    pub pitch_deg: f32,
    pub norm_x: f32,
    pub norm_y: f32,
    pub hover_t: f32,
    pub tilt_factor: f32,
}

/// Parameters controlling physical optical prismatic rim dispersion on glass edges.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PrismaticRimParams {
    pub intensity: f32,
    pub hover_boost: f32,
    pub yaw_deg: f32,
    pub pitch_deg: f32,
    pub norm_x: f32,
    pub norm_y: f32,
    /// When `true`, CPU optical renderers (`optics.rs`) preserve full physical RGB wallpaper
    /// refraction dispersion and inner bevel lighting while suppressing the 1× CPU outer hairline
    /// crest so `OverlayPrimitive::PrismaticRim` can draw a razor-smooth 2× Direct2D analytic
    /// vector crystal rim without double borders or shallow-diagonal stair-stepping.
    pub vector_rim_mode: bool,
}

impl Default for PrismaticRimParams {
    fn default() -> Self {
        Self {
            intensity: 0.78,
            hover_boost: 0.0,
            yaw_deg: 0.0,
            pitch_deg: 0.0,
            norm_x: 0.0,
            norm_y: 0.0,
            vector_rim_mode: false,
        }
    }
}

impl PrismaticRimParams {
    pub const fn disabled() -> Self {
        Self {
            intensity: 0.0,
            hover_boost: 0.0,
            yaw_deg: 0.0,
            pitch_deg: 0.0,
            norm_x: 0.0,
            norm_y: 0.0,
            vector_rim_mode: false,
        }
    }

    pub fn from_pose(pose: SpatialPose, cfg: &SpatialFoldConfig) -> Self {
        Self {
            intensity: cfg.prismatic_rim_intensity.clamp(0.0, 1.0),
            hover_boost: pose.hover_t.clamp(0.0, 1.0),
            yaw_deg: pose.yaw_deg,
            pitch_deg: pose.pitch_deg,
            norm_x: pose.norm_x.clamp(-1.0, 1.0),
            norm_y: pose.norm_y.clamp(-1.0, 1.0),
            vector_rim_mode: false,
        }
    }

    #[inline]
    pub const fn with_vector_rim(mut self, enabled: bool) -> Self {
        self.vector_rim_mode = enabled;
        self
    }
}

/// Evaluated optical prismatic rim sample at a single perimeter point.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PrismaticRimSample {
    /// Optical prism hue RGB in `0.0..=255.0`.
    pub tint_r: f32,
    pub tint_g: f32,
    pub tint_b: f32,
    /// Spectral dispersion weight (`0.0..=1.0`), modulated by 3D incidence & background luminance.
    pub chroma_weight: f32,
    /// Clean silver-white glass specular weight (`0.0..=1.0`) preserving neutral crystal whitespace.
    pub neutral_weight: f32,
    /// Subtractive cut-crystal filter weight (`0.0..=0.58`) for bright/white wallpapers.
    pub subtractive_tint: f32,
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let denom = edge1 - edge0;
    if denom.abs() < 1e-6 {
        return if x >= edge1 { 1.0 } else { 0.0 };
    }
    let t = ((x - edge0) / denom).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Computes the 5-zone 3D spatial pose for a card centered at `(cx, cy)` inside the monitor work area.
#[allow(clippy::too_many_arguments)]
pub fn compute_spatial_pose(
    cx: f32,
    cy: f32,
    work_l: f32,
    work_t: f32,
    work_w: f32,
    work_h: f32,
    cfg: &SpatialFoldConfig,
    hover_t: f32,
    angle_scale: f32,
) -> SpatialPose {
    let safe_w = work_w.max(1.0);
    let safe_h = work_h.max(1.0);
    let work_cx = work_l + safe_w * 0.5;
    let work_cy = work_t + safe_h * 0.5;
    let nx = ((cx - work_cx) / (safe_w * 0.5)).clamp(-1.0, 1.0);
    let ny = ((cy - work_cy) / (safe_h * 0.5)).clamp(-1.0, 1.0);
    let hover = if hover_t.is_finite() {
        hover_t.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let max_angle = if cfg.max_angle_deg.is_finite() {
        cfg.max_angle_deg.clamp(0.0, 18.0)
    } else {
        0.0
    };
    let scale_in = if angle_scale.is_finite() {
        angle_scale.clamp(0.0, 1.0)
    } else {
        0.0
    };

    if !cfg.enabled || max_angle <= 0.001 || scale_in <= 0.001 {
        return SpatialPose {
            yaw_deg: 0.0,
            pitch_deg: 0.0,
            norm_x: nx,
            norm_y: ny,
            hover_t: hover,
            tilt_factor: 0.0,
        };
    }

    let (raw_yaw, raw_pitch) = match cfg.mode {
        SpatialFoldMode::Adaptive => {
            // Left/right wing columns (|nx| >= 0.44) share a unified coplanar wing yaw so vertically
            // stacked cards stay 100% seamless with zero wedge gaps; tight center deadzone (0.10..0.44)
            // lets widgets placed outside screen center smoothly catch crisp spatial depth.
            let tx = smoothstep(0.10, 0.44, nx.abs());
            // Left (nx < 0) => yaw > 0 (left hinge at Z=0, inner right edge recedes into +Z)
            let yaw = if nx == 0.0 {
                0.0
            } else {
                -nx.signum() * tx * max_angle
            };
            // Apparent perspective elevation angle for 5-zone directional prismatic rim lighting:
            // top (ny < 0) => negative pitch (downward incidence onto bottom edge),
            // mid (ny = 0) => 0, bottom (ny > 0) => positive pitch (upward incidence onto top edge).
            let pitch = ny * yaw.abs() * 0.45;
            (yaw, pitch)
        }
        SpatialFoldMode::Trifold => {
            // Crisp 3-column tri-fold: |nx| >= 0.22 unified ±max_angle, smooth ramp in 0.10..0.22.
            let tx = smoothstep(0.10, 0.22, nx.abs());
            let yaw = if nx == 0.0 {
                0.0
            } else {
                -nx.signum() * tx * max_angle
            };
            let pitch = ny * yaw.abs() * 0.45;
            (yaw, pitch)
        }
    };

    let flatten = if cfg.hover_flatten {
        1.0 - 0.40 * hover
    } else {
        1.0
    };
    let eff_scale = scale_in * flatten;
    let yaw_deg = raw_yaw * eff_scale;
    let pitch_deg = raw_pitch * eff_scale;

    let nyaw = yaw_deg / max_angle.max(1e-4);
    let npitch = pitch_deg / (max_angle * 0.45).max(1e-4);
    let tilt_factor = (nyaw * nyaw + npitch * npitch).sqrt().clamp(0.0, 1.0);

    SpatialPose {
        yaw_deg,
        pitch_deg,
        norm_x: nx,
        norm_y: ny,
        hover_t: hover,
        tilt_factor,
    }
}

/// Perspective focal distance in pixels for a card of dimensions `(card_w, card_h)`.
#[inline]
pub fn focal_distance(card_w: f32, card_h: f32) -> f32 {
    (card_w.max(card_h) * 3.2).max(900.0)
}

/// Shared global 1-point perspective camera focal distance in pixels for a monitor work area.
#[inline]
pub fn wing_focal_distance(work_w: f32, work_h: f32) -> f32 {
    (work_w.max(work_h) * 0.85).max(1350.0)
}

/// Row-vector 4×4 scale matrix `diag(sx, sy, sz, 1.0)`.
#[inline]
pub fn scale_4x4(sx: f32, sy: f32, sz: f32) -> Matrix4x4 {
    Matrix4x4 {
        M11: sx,  M12: 0.0, M13: 0.0, M14: 0.0,
        M21: 0.0, M22: sy,  M23: 0.0, M24: 0.0,
        M31: 0.0, M32: 0.0, M33: sz,  M34: 0.0,
        M41: 0.0, M42: 0.0, M43: 0.0, M44: 1.0,
    }
}

/// Composes `scale_4x4(1/ss, 1/ss, 1.0) * fold_mat` in row-vector convention so a supersampled
/// surface at scale `ss` (e.g. `2.0×`) projects `(ss * lx, ss * ly)` to the exact same screen
/// point as `fold_mat` projects logical `(lx, ly)`.
#[inline]
pub fn supersampled_fold_matrix(surface_scale: f32, fold_mat: &Matrix4x4) -> Matrix4x4 {
    if surface_scale <= 1.01 {
        return *fold_mat;
    }
    let inv = 1.0 / surface_scale;
    mul_mat4(&scale_4x4(inv, inv, 1.0), fold_mat)
}

#[inline]
pub(crate) fn mul_mat4(a: &Matrix4x4, b: &Matrix4x4) -> Matrix4x4 {
    let ar = [
        [a.M11, a.M12, a.M13, a.M14],
        [a.M21, a.M22, a.M23, a.M24],
        [a.M31, a.M32, a.M33, a.M34],
        [a.M41, a.M42, a.M43, a.M44],
    ];
    let br = [
        [b.M11, b.M12, b.M13, b.M14],
        [b.M21, b.M22, b.M23, b.M24],
        [b.M31, b.M32, b.M33, b.M34],
        [b.M41, b.M42, b.M43, b.M44],
    ];
    let mut c = [[0.0f32; 4]; 4];
    for i in 0..4 {
        for j in 0..4 {
            c[i][j] = ar[i][0] * br[0][j]
                + ar[i][1] * br[1][j]
                + ar[i][2] * br[2][j]
                + ar[i][3] * br[3][j];
        }
    }
    Matrix4x4 {
        M11: c[0][0], M12: c[0][1], M13: c[0][2], M14: c[0][3],
        M21: c[1][0], M22: c[1][1], M23: c[1][2], M24: c[1][3],
        M31: c[2][0], M32: c[2][1], M33: c[2][2], M34: c[2][3],
        M41: c[3][0], M42: c[3][1], M43: c[3][2], M44: c[3][3],
    }
}

/// Builds the DirectComposition row-vector 4×4 perspective fold matrix:
/// `T(-pivot_x, -pivot_y, 0) * R_y(yaw) * R_x(pitch) * P(d) * T(pivot_x, pivot_y, 0)`.
///
/// Returns `None` when `|yaw_deg| < 0.05 && |pitch_deg| < 0.05` so callers can detach
/// `IDCompositionMatrixTransform3D` for zero idle compositor overhead.
pub fn build_dcomp_fold_matrix(
    pivot_x: f32,
    pivot_y: f32,
    card_w: f32,
    card_h: f32,
    yaw_deg: f32,
    pitch_deg: f32,
) -> Option<Matrix4x4> {
    if !yaw_deg.is_finite() || !pitch_deg.is_finite() {
        return None;
    }
    if yaw_deg.abs() < 0.05 && pitch_deg.abs() < 0.05 {
        return None;
    }

    let yaw = yaw_deg.to_radians();
    let pitch = pitch_deg.to_radians();
    let (sy, cy) = yaw.sin_cos();
    let (sx, cx) = pitch.sin_cos();
    let inv_d = 1.0 / focal_distance(card_w, card_h);

    let t_neg = Matrix4x4 {
        M11: 1.0, M12: 0.0, M13: 0.0, M14: 0.0,
        M21: 0.0, M22: 1.0, M23: 0.0, M24: 0.0,
        M31: 0.0, M32: 0.0, M33: 1.0, M34: 0.0,
        M41: -pivot_x, M42: -pivot_y, M43: 0.0, M44: 1.0,
    };
    // Row-vector RotateY(yaw): x' = dx*cos(yaw), z' = dx*sin(yaw)
    let r_y = Matrix4x4 {
        M11: cy,  M12: 0.0, M13: sy,  M14: 0.0,
        M21: 0.0, M22: 1.0, M23: 0.0, M24: 0.0,
        M31: -sy, M32: 0.0, M33: cy,  M34: 0.0,
        M41: 0.0, M42: 0.0, M43: 0.0, M44: 1.0,
    };
    // Row-vector RotateX(pitch): y' = dy*cos(pitch), z' = -dy*sin(pitch)
    let r_x = Matrix4x4 {
        M11: 1.0, M12: 0.0, M13: 0.0, M14: 0.0,
        M21: 0.0, M22: cx,  M23: -sx, M24: 0.0,
        M31: 0.0, M32: sx,  M33: cx,  M34: 0.0,
        M41: 0.0, M42: 0.0, M43: 0.0, M44: 1.0,
    };
    // Left-handed screen perspective: w' = 1 + z'/d
    let p_d = Matrix4x4 {
        M11: 1.0, M12: 0.0, M13: 0.0, M14: 0.0,
        M21: 0.0, M22: 1.0, M23: 0.0, M24: 0.0,
        M31: 0.0, M32: 0.0, M33: 1.0, M34: inv_d,
        M41: 0.0, M42: 0.0, M43: 0.0, M44: 1.0,
    };
    let t_pos = Matrix4x4 {
        M11: 1.0, M12: 0.0, M13: 0.0, M14: 0.0,
        M21: 0.0, M22: 1.0, M23: 0.0, M24: 0.0,
        M31: 0.0, M32: 0.0, M33: 1.0, M34: 0.0,
        M41: pivot_x, M42: pivot_y, M43: 0.0, M44: 1.0,
    };

    let m0 = mul_mat4(&t_neg, &r_y);
    let m1 = mul_mat4(&m0, &r_x);
    let m2 = mul_mat4(&m1, &p_d);
    Some(mul_mat4(&m2, &t_pos))
}

/// Builds a unified screen-center 1-point perspective folding-wing 4×4 matrix in DirectComposition
/// row-vector convention for a visual whose local `(0, 0)` sits at `(surf_left, surf_top)` on screen,
/// rotating around an explicit vertical screen-space hinge at `x = hinge_x, z = 0` and viewed from
/// ONE shared vanishing point at `(work_left + work_w * 0.5, work_top + work_h * 0.5)`.
///
/// Returns `None` when `|yaw_deg| < 0.05` or inputs are non-finite/degenerate.
#[allow(clippy::too_many_arguments)]
pub fn build_dcomp_wing_fold_matrix_hinged(
    surf_left: f32,
    surf_top: f32,
    hinge_x: f32,
    work_left: f32,
    work_top: f32,
    work_w: f32,
    work_h: f32,
    yaw_deg: f32,
) -> Option<Matrix4x4> {
    if !yaw_deg.is_finite()
        || !hinge_x.is_finite()
        || yaw_deg.abs() < 0.05
        || work_w <= 1.0
        || work_h <= 1.0
    {
        return None;
    }

    let vp_x = work_left + work_w * 0.5;
    let vp_y = work_top + work_h * 0.5;
    let a = yaw_deg.to_radians();
    let (sa, ca) = a.sin_cos();
    let inv_d = 1.0 / wing_focal_distance(work_w, work_h);

    // M = T(surf_left - hinge_x, surf_top - vp_y, 0)
    //   * R_y(a)
    //   * T(hinge_x - vp_x, 0, 0)
    //   * P(D)
    //   * T(vp_x - surf_left, vp_y - surf_top, 0)
    let t1 = Matrix4x4 {
        M11: 1.0, M12: 0.0, M13: 0.0, M14: 0.0,
        M21: 0.0, M22: 1.0, M23: 0.0, M24: 0.0,
        M31: 0.0, M32: 0.0, M33: 1.0, M34: 0.0,
        M41: surf_left - hinge_x, M42: surf_top - vp_y, M43: 0.0, M44: 1.0,
    };
    let r_y = Matrix4x4 {
        M11: ca,  M12: 0.0, M13: sa,  M14: 0.0,
        M21: 0.0, M22: 1.0, M23: 0.0, M24: 0.0,
        M31: -sa, M32: 0.0, M33: ca,  M34: 0.0,
        M41: 0.0, M42: 0.0, M43: 0.0, M44: 1.0,
    };
    let t2 = Matrix4x4 {
        M11: 1.0, M12: 0.0, M13: 0.0, M14: 0.0,
        M21: 0.0, M22: 1.0, M23: 0.0, M24: 0.0,
        M31: 0.0, M32: 0.0, M33: 1.0, M34: 0.0,
        M41: hinge_x - vp_x, M42: 0.0, M43: 0.0, M44: 1.0,
    };
    let p_d = Matrix4x4 {
        M11: 1.0, M12: 0.0, M13: 0.0, M14: 0.0,
        M21: 0.0, M22: 1.0, M23: 0.0, M24: 0.0,
        M31: 0.0, M32: 0.0, M33: 1.0, M34: inv_d,
        M41: 0.0, M42: 0.0, M43: 0.0, M44: 1.0,
    };
    let t3 = Matrix4x4 {
        M11: 1.0, M12: 0.0, M13: 0.0, M14: 0.0,
        M21: 0.0, M22: 1.0, M23: 0.0, M24: 0.0,
        M31: 0.0, M32: 0.0, M33: 1.0, M34: 0.0,
        M41: vp_x - surf_left, M42: vp_y - surf_top, M43: 0.0, M44: 1.0,
    };

    let m0 = mul_mat4(&t1, &r_y);
    let m1 = mul_mat4(&m0, &t2);
    let m2 = mul_mat4(&m1, &p_d);
    Some(mul_mat4(&m2, &t3))
}

/// Builds a unified screen-center 1-point perspective folding-wing 4×4 matrix hinged at the
/// shared wing outer edge (`work_left + 16` for left wing `yaw_deg > 0`, `work_left + work_w - 16`
/// for right wing `yaw_deg < 0`), while keeping the vanishing point at work-area center
/// `(work_left + work_w * 0.5, work_top + work_h * 0.5)`:
/// - All cards on the same wing (both vertically stacked and horizontally adjacent columns) lie on
///   one single continuous 3D plane, eliminating louver/sawtooth top-edge steps between col 1 & col 2.
/// - Matches [`build_dcomp_wing_fold_matrix`] (used by magnetic seams & custom widgets) identically.
/// - Mirrored left/right equal-width cards exhibit 100% mathematically symmetric projected width,
///   height, and top/bottom perspective slopes at any margin.
#[allow(clippy::too_many_arguments)]
pub fn build_dcomp_wing_fold_matrix_for_card(
    surf_left: f32,
    surf_top: f32,
    card_left: f32,
    card_w: f32,
    work_left: f32,
    work_top: f32,
    work_w: f32,
    work_h: f32,
    yaw_deg: f32,
) -> Option<Matrix4x4> {
    let _ = (card_left, card_w);
    build_dcomp_wing_fold_matrix(
        surf_left, surf_top, work_left, work_top, work_w, work_h, yaw_deg,
    )
}

#[inline]
fn identity_mat4() -> Matrix4x4 {
    Matrix4x4 {
        M11: 1.0, M12: 0.0, M13: 0.0, M14: 0.0,
        M21: 0.0, M22: 1.0, M23: 0.0, M24: 0.0,
        M31: 0.0, M32: 0.0, M33: 1.0, M34: 0.0,
        M41: 0.0, M42: 0.0, M43: 0.0, M44: 1.0,
    }
}

#[inline]
fn mat4_to_array(m: &Matrix4x4) -> [f32; 16] {
    [
        m.M11, m.M12, m.M13, m.M14,
        m.M21, m.M22, m.M23, m.M24,
        m.M31, m.M32, m.M33, m.M34,
        m.M41, m.M42, m.M43, m.M44,
    ]
}

/// Builds a unified screen-center 1-point perspective folding-wing 4×4 matrix with an optional
/// restrained local 3D magnetic-levitation micro-tilt and micro-scale around the card center.
///
/// When `|hover_yaw_deg| < 1e-4 && |hover_pitch_deg| < 1e-4 && |hover_scale - 1.0| < 1e-4`,
/// delegates directly to [`build_dcomp_wing_fold_matrix_for_card`] (falling back to identity
/// when flat), preserving 100% identical shared-hinge coplanar wing math.
#[allow(clippy::too_many_arguments)]
pub fn build_dcomp_wing_fold_matrix_for_card_interactive(
    surf_left: f32,
    surf_top: f32,
    card_left: f32,
    card_top: f32,
    card_w: f32,
    card_h: f32,
    work_left: f32,
    work_top: f32,
    work_w: f32,
    work_h: f32,
    yaw_deg: f32,
    hover_yaw_deg: f32,
    hover_pitch_deg: f32,
    hover_scale: f32,
) -> [f32; 16] {
    let hy = if hover_yaw_deg.is_finite() { hover_yaw_deg } else { 0.0 };
    let hp = if hover_pitch_deg.is_finite() { hover_pitch_deg } else { 0.0 };
    let hs = if hover_scale.is_finite() { hover_scale } else { 1.0 };

    let base_wing = build_dcomp_wing_fold_matrix_for_card(
        surf_left, surf_top, card_left, card_w, work_left, work_top, work_w, work_h, yaw_deg,
    );

    if hy.abs() < 1e-4 && hp.abs() < 1e-4 && (hs - 1.0).abs() < 1e-4 {
        let m = base_wing.unwrap_or_else(identity_mat4);
        return mat4_to_array(&m);
    }

    let scale = hs.clamp(0.98, 1.03);
    let pitch = hp.clamp(-3.0, 3.0).to_radians();
    let yaw = hy.clamp(-3.0, 3.0).to_radians();
    let (sx, cx) = pitch.sin_cos();
    let (sy, cy) = yaw.sin_cos();

    let local_cx = (card_left - surf_left) + card_w * 0.5;
    let local_cy = (card_top - surf_top) + card_h * 0.5;

    let t_neg = Matrix4x4 {
        M11: 1.0, M12: 0.0, M13: 0.0, M14: 0.0,
        M21: 0.0, M22: 1.0, M23: 0.0, M24: 0.0,
        M31: 0.0, M32: 0.0, M33: 1.0, M34: 0.0,
        M41: -local_cx, M42: -local_cy, M43: 0.0, M44: 1.0,
    };
    let s_mat = scale_4x4(scale, scale, 1.0);
    let r_x = Matrix4x4 {
        M11: 1.0, M12: 0.0, M13: 0.0, M14: 0.0,
        M21: 0.0, M22: cx,  M23: -sx, M24: 0.0,
        M31: 0.0, M32: sx,  M33: cx,  M34: 0.0,
        M41: 0.0, M42: 0.0, M43: 0.0, M44: 1.0,
    };
    let r_y = Matrix4x4 {
        M11: cy,  M12: 0.0, M13: sy,  M14: 0.0,
        M21: 0.0, M22: 1.0, M23: 0.0, M24: 0.0,
        M31: -sy, M32: 0.0, M33: cy,  M34: 0.0,
        M41: 0.0, M42: 0.0, M43: 0.0, M44: 1.0,
    };
    let t_pos = Matrix4x4 {
        M11: 1.0, M12: 0.0, M13: 0.0, M14: 0.0,
        M21: 0.0, M22: 1.0, M23: 0.0, M24: 0.0,
        M31: 0.0, M32: 0.0, M33: 1.0, M34: 0.0,
        M41: local_cx, M42: local_cy, M43: 0.0, M44: 1.0,
    };

    let m0 = mul_mat4(&t_neg, &s_mat);
    let m1 = mul_mat4(&m0, &r_x);
    let m2 = mul_mat4(&m1, &r_y);

    let composed = if let Some(wing) = base_wing {
        let local_mat = mul_mat4(&m2, &t_pos);
        mul_mat4(&local_mat, &wing)
    } else {
        let inv_d = 1.0 / focal_distance(card_w.max(1.0), card_h.max(1.0));
        let p_d = Matrix4x4 {
            M11: 1.0, M12: 0.0, M13: 0.0, M14: 0.0,
            M21: 0.0, M22: 1.0, M23: 0.0, M24: 0.0,
            M31: 0.0, M32: 0.0, M33: 1.0, M34: inv_d,
            M41: 0.0, M42: 0.0, M43: 0.0, M44: 1.0,
        };
        let m3 = mul_mat4(&m2, &p_d);
        mul_mat4(&m3, &t_pos)
    };

    mat4_to_array(&composed)
}

/// Legacy 7-argument screen-edge hinged wing fold matrix (`work_left + 16` / `work_right - 16`).
/// New callers with known card bounds should prefer [`build_dcomp_wing_fold_matrix_for_card`] so
/// mirrored left/right cards at arbitrary margins remain 100% symmetric without `+Z` depth drift.
pub fn build_dcomp_wing_fold_matrix(
    surf_left: f32,
    surf_top: f32,
    work_left: f32,
    work_top: f32,
    work_w: f32,
    work_h: f32,
    yaw_deg: f32,
) -> Option<Matrix4x4> {
    let hinge_x = if yaw_deg > 0.0 {
        work_left + 16.0
    } else {
        work_left + work_w - 16.0
    };
    build_dcomp_wing_fold_matrix_hinged(
        surf_left, surf_top, hinge_x, work_left, work_top, work_w, work_h, yaw_deg,
    )
}

/// Computes symmetric integer pixel padding `(pad_x, pad_y)` needed around a card at
/// `(card_left, card_top, card_w, card_h)` under the card-outer-edge hinged wing fold projection,
/// including worst-case interactive hover micro-tilt/scale (`±1.8°`, `1.008×`) and `PrismaticRim`
/// outer halo safety margin so outer wing edges never clip under 3D perspective.
#[allow(clippy::too_many_arguments)]
pub fn compute_wing_fold_padding(
    card_left: f32,
    card_top: f32,
    card_w: f32,
    card_h: f32,
    work_left: f32,
    work_top: f32,
    work_w: f32,
    work_h: f32,
    yaw_deg: f32,
) -> (i32, i32) {
    if !yaw_deg.is_finite() || yaw_deg.abs() < 0.05 || card_w <= 0.0 || card_h <= 0.0 {
        return (0, 0);
    }
    let Some(m) = build_dcomp_wing_fold_matrix_for_card(
        card_left, card_top, card_left, card_w, work_left, work_top, work_w, work_h, yaw_deg,
    ) else {
        return (0, 0);
    };
    let corners = [(0.0, 0.0), (card_w, 0.0), (card_w, card_h), (0.0, card_h)];
    let mut over_x = 0.0f32;
    let mut over_y = 0.0f32;
    for &(cx, cy) in &corners {
        let (sx, sy) = project_point_2d(&m, cx, cy);
        over_x = over_x.max(-sx).max(sx - card_w);
        over_y = over_y.max(-sy).max(sy - card_h);
    }
    // Account for worst-case hover micro-scale (1.008x) and micro-tilt (±1.8 deg) across both
    // signs symmetrically so left/right mirrored cards keep identical integer padding.
    for &hy in &[-1.8f32, 1.8f32] {
        for &hp in &[-1.8f32, 1.8f32] {
            let arr = build_dcomp_wing_fold_matrix_for_card_interactive(
                card_left, card_top, card_left, card_top, card_w, card_h,
                work_left, work_top, work_w, work_h, yaw_deg, hy, hp, 1.008,
            );
            let mi = Matrix4x4 {
                M11: arr[0],  M12: arr[1],  M13: arr[2],  M14: arr[3],
                M21: arr[4],  M22: arr[5],  M23: arr[6],  M24: arr[7],
                M31: arr[8],  M32: arr[9],  M33: arr[10], M34: arr[11],
                M41: arr[12], M42: arr[13], M43: arr[14], M44: arr[15],
            };
            for &(cx, cy) in &corners {
                let (sx, sy) = project_point_2d(&mi, cx, cy);
                over_x = over_x.max(-sx).max(sx - card_w);
                over_y = over_y.max(-sy).max(sy - card_h);
            }
        }
    }
    // Reserve sufficient rim halo clearance (`PrismaticRim` 3.4*dpi + 1.55*dpi + 2x SSAA filter)
    // while keeping outer-wing padding well within `outer_margin_x` (18*dpi).
    let rim_safety = ((card_w.min(card_h) / 36.0).round() as i32).clamp(8, 12);
    let pad_x = ((over_x - 1e-4).max(0.0).ceil() as i32 + rim_safety).clamp(0, 160);
    let pad_y = ((over_y - 1e-4).max(0.0).ceil() as i32 + rim_safety).clamp(0, 160);
    (pad_x, pad_y)
}

/// Projects a 2D point `(x, y)` on the `z = 0` card plane through a DirectComposition `Matrix4x4`.
#[inline]
pub fn project_point_2d(mat: &Matrix4x4, x: f32, y: f32) -> (f32, f32) {
    let hx = x * mat.M11 + y * mat.M21 + mat.M41;
    let hy = x * mat.M12 + y * mat.M22 + mat.M42;
    let hw = x * mat.M14 + y * mat.M24 + mat.M44;
    if hw.abs() < 1e-6 {
        (x, y)
    } else {
        (hx / hw, hy / hw)
    }
}

/// Exact inverse 2D homography from screen-space `(sx, sy)` back onto the card's `z = 0` plane.
/// Uses columns `(0, 1, 3)` of rows `(0, 1, 3)` of `Matrix4x4`.
#[inline]
pub fn unproject_point_2d(mat: &Matrix4x4, sx: f32, sy: f32) -> Option<(f32, f32)> {
    let (a, b, c) = (mat.M11, mat.M12, mat.M14);
    let (d, e, f) = (mat.M21, mat.M22, mat.M24);
    let (g, h, i) = (mat.M41, mat.M42, mat.M44);

    let c00 = e * i - f * h;
    let c01 = -(d * i - f * g);
    let c02 = d * h - e * g;

    let c10 = -(b * i - c * h);
    let c11 = a * i - c * g;
    let c12 = -(a * h - b * g);

    let c20 = b * f - c * e;
    let c21 = -(a * f - c * d);
    let c22 = a * e - b * d;

    let det = a * c00 + b * c01 + c * c02;
    if !det.is_finite() || det.abs() < 1e-9 {
        return None;
    }

    let ux = sx * c00 + sy * c01 + c02;
    let uy = sx * c10 + sy * c11 + c12;
    let uw = sx * c20 + sy * c21 + c22;
    if !uw.is_finite() || uw.abs() < 1e-9 {
        return None;
    }
    Some((ux / uw, uy / uw))
}

/// Computes symmetric integer pixel margin `(pad_x, pad_y)` required around a `(card_w, card_h)`
/// visual so worst-case `(±max_angle_deg, ±max_angle_deg * 0.38)` perspective fold never clips.
pub fn compute_fold_padding(card_w: f32, card_h: f32, max_angle_deg: f32) -> (i32, i32) {
    if !max_angle_deg.is_finite() || max_angle_deg.abs() < 0.05 || card_w <= 0.0 || card_h <= 0.0 {
        return (0, 0);
    }
    let ang = max_angle_deg.abs().clamp(0.0, 18.0);
    let pitch = ang * 0.38;
    let px = card_w * 0.5;
    let py = card_h * 0.5;
    let corners = [(0.0, 0.0), (card_w, 0.0), (card_w, card_h), (0.0, card_h)];

    let mut over_x = 0.0f32;
    let mut over_y = 0.0f32;
    for &(yaw_s, pitch_s) in &[(ang, pitch), (ang, -pitch), (-ang, pitch), (-ang, -pitch)] {
        if let Some(m) = build_dcomp_fold_matrix(px, py, card_w, card_h, yaw_s, pitch_s) {
            for &(cx, cy) in &corners {
                let (sx, sy) = project_point_2d(&m, cx, cy);
                over_x = over_x.max(-sx).max(sx - card_w);
                over_y = over_y.max(-sy).max(sy - card_h);
            }
        }
    }
    let pad_x = (over_x.ceil() as i32 + 4).clamp(0, 160);
    let pad_y = (over_y.ceil() as i32 + 4).clamp(0, 160);
    (pad_x, pad_y)
}

/// Shared physical optical prismatic rim evaluator (Luce Desk cut-crystal dispersion model).
///
/// - `nx, ny`: outward unit edge normal at the bevel pixel.
/// - `perimeter_t`: normalized arc/perimeter coordinate (typically `0.0..=1.0`).
/// - `bg_luma`: local/scene background luminance in `0.0..=1.0`.
/// - `params`: live 3D pose & prismatic intensity parameters.
#[inline]
pub fn eval_prismatic_rim(
    nx: f32,
    ny: f32,
    perimeter_t: f32,
    bg_luma: f32,
    params: &PrismaticRimParams,
) -> PrismaticRimSample {
    let base_intensity = if params.intensity.is_finite() {
        params.intensity.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if base_intensity <= 0.001 {
        return PrismaticRimSample {
            tint_r: 255.0,
            tint_g: 255.0,
            tint_b: 255.0,
            chroma_weight: 0.0,
            neutral_weight: 1.0,
            subtractive_tint: 0.0,
        };
    }

    let hover = if params.hover_boost.is_finite() {
        params.hover_boost.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let luma = if bg_luma.is_finite() {
        bg_luma.clamp(0.0, 1.0)
    } else {
        0.5
    };

    // 1. Angle-driven 3D projection vector L = (sin(yaw), -sin(pitch)).
    //    Top-left (yaw > 0, pitch < 0) => L points (+x, +y), so right/bottom edges disperse while
    //    top-left stays crisp silver-white crystal glass.
    let lx = params.yaw_deg.to_radians().sin();
    let ly = -params.pitch_deg.to_radians().sin();
    let tilt_mag = (lx * lx + ly * ly).sqrt();
    let tilt_presence = smoothstep(0.015, 0.145, tilt_mag);

    // Corner curvature highlight (0 on flat straight edges, 1 at 45-degree rounded corners).
    let corner_curv = (nx * ny).abs() * 2.0;

    // Center / un-tilted state: serene crystal dispersion concentrated at rounded corners.
    let center_chroma = 0.26 + 0.38 * corner_curv * (0.55 + 0.45 * ((nx + ny) * 0.5).max(0.0));

    // Tilted state: crisp forward projection along L, ~45% clean silver-white whitespace on backlit side.
    let tilted_chroma = if tilt_mag > 1e-4 {
        let inv_m = 1.0 / tilt_mag;
        let inc = (nx * lx + ny * ly) * inv_m;
        let dir_lobe = smoothstep(-0.12, 0.78, inc);
        (dir_lobe * 0.96 + corner_curv * dir_lobe.max(0.10) * 0.24).clamp(0.0, 1.0)
    } else {
        center_chroma
    };

    let spatial_mask = center_chroma * (1.0 - tilt_presence) + tilted_chroma * tilt_presence;

    // 2. High-purity 4-stop optical prism palette (ice-cyan/periwinkle -> emerald-mint -> rose-coral -> champagne).
    const PALETTE: [(f32, f32, f32); 4] = [
        (78.0, 174.0, 255.0),
        (56.0, 232.0, 152.0),
        (250.0, 92.0, 148.0),
        (252.0, 198.0, 114.0),
    ];
    let phi = ny.atan2(nx) * 1.15
        + perimeter_t * 2.2
        + params.yaw_deg * 0.09
        - params.pitch_deg * 0.075
        + params.norm_x * 0.7
        + params.norm_y * 0.55
        + hover * 0.45;
    let u = (phi * (4.0 / TAU)).rem_euclid(4.0);
    let idx = (u.floor() as usize) & 3;
    let next_idx = (idx + 1) & 3;
    let frac = u - u.floor();
    let s = frac * frac * (3.0 - 2.0 * frac);
    let (r0, g0, b0) = PALETTE[idx];
    let (r1, g1, b1) = PALETTE[next_idx];
    let tint_r = r0 + (r1 - r0) * s;
    let tint_g = g0 + (g1 - g0) * s;
    let tint_b = b0 + (b1 - b0) * s;

    // 3. Hover boost (+28% intensity) & luminance coupling (~+40% chromatic presence at 1080p viewing distance).
    let eff_intensity = (base_intensity * (1.0 + 0.28 * hover)).clamp(0.0, 1.28);
    // Dark wallpaper attenuation prevents cheap glowing RGB neon strips on dark scenes.
    let luma_atten = 0.44 + 0.56 * luma.sqrt();
    let chroma_weight = (eff_intensity * spatial_mask * luma_atten * 1.16).clamp(0.0, 1.0);
    let neutral_weight = ((1.0 - spatial_mask * 0.65) * (0.68 + 0.32 * luma_atten)).clamp(0.16, 1.0);

    // Bright/white wallpaper subtractive glass filtering (colored cut-crystal refraction edge).
    let bright_t = ((luma - 0.60) / 0.40).clamp(0.0, 1.0);
    let subtractive_tint = (eff_intensity * spatial_mask * bright_t * 0.64).clamp(0.0, 0.68);

    PrismaticRimSample {
        tint_r,
        tint_g,
        tint_b,
        chroma_weight,
        neutral_weight,
        subtractive_tint,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spatial_fold_mode_lossy_parsing() {
        assert_eq!(SpatialFoldMode::from_str_lossy("trifold"), SpatialFoldMode::Trifold);
        assert_eq!(SpatialFoldMode::from_str_lossy("Tri-Fold"), SpatialFoldMode::Trifold);
        assert_eq!(SpatialFoldMode::from_str_lossy("adaptive"), SpatialFoldMode::Adaptive);
        assert_eq!(SpatialFoldMode::from_str_lossy("unknown"), SpatialFoldMode::Adaptive);
    }

    #[test]
    fn five_zone_pose_signs_symmetry_and_hover_flatten() {
        let (wl, wt, ww, wh) = (0.0f32, 0.0f32, 1920.0f32, 1040.0f32);
        for mode in [SpatialFoldMode::Adaptive, SpatialFoldMode::Trifold] {
            let cfg = SpatialFoldConfig {
                enabled: true,
                mode,
                max_angle_deg: 10.0,
                hover_flatten: true,
                prismatic_rim_intensity: 0.78,
            };

            let tl = compute_spatial_pose(160.0, 100.0, wl, wt, ww, wh, &cfg, 0.0, 1.0);
            let tr = compute_spatial_pose(1920.0 - 160.0, 100.0, wl, wt, ww, wh, &cfg, 0.0, 1.0);
            let bl = compute_spatial_pose(160.0, 1040.0 - 100.0, wl, wt, ww, wh, &cfg, 0.0, 1.0);
            let br = compute_spatial_pose(1920.0 - 160.0, 1040.0 - 100.0, wl, wt, ww, wh, &cfg, 0.0, 1.0);
            let center = compute_spatial_pose(960.0, 520.0, wl, wt, ww, wh, &cfg, 0.0, 1.0);

            // Exact 5-zone sign convention
            assert!(tl.yaw_deg > 5.0 && tl.pitch_deg < -1.5, "{mode:?} tl={tl:?}");
            assert!(tr.yaw_deg < -5.0 && tr.pitch_deg < -1.5, "{mode:?} tr={tr:?}");
            assert!(bl.yaw_deg > 5.0 && bl.pitch_deg > 1.5, "{mode:?} bl={bl:?}");
            assert!(br.yaw_deg < -5.0 && br.pitch_deg > 1.5, "{mode:?} br={br:?}");
            assert!(center.yaw_deg.abs() < 1e-5 && center.pitch_deg.abs() < 1e-5, "{mode:?} center={center:?}");

            // Mirror symmetry across X and Y
            assert!((tl.yaw_deg + tr.yaw_deg).abs() < 1e-4);
            assert!((tl.pitch_deg - tr.pitch_deg).abs() < 1e-4);
            assert!((tl.yaw_deg - bl.yaw_deg).abs() < 1e-4);
            assert!((tl.pitch_deg + bl.pitch_deg).abs() < 1e-4);
            assert!((bl.yaw_deg + br.yaw_deg).abs() < 1e-4);
            assert!((bl.pitch_deg - br.pitch_deg).abs() < 1e-4);

            // hover_flatten reduces both yaw & pitch by exact 40% at hover_t = 1.0
            let tl_hover = compute_spatial_pose(160.0, 100.0, wl, wt, ww, wh, &cfg, 1.0, 1.0);
            assert!((tl_hover.yaw_deg - tl.yaw_deg * 0.60).abs() < 1e-4);
            assert!((tl_hover.pitch_deg - tl.pitch_deg * 0.60).abs() < 1e-4);
        }

        // Trifold unified wing angle at |nx| >= 0.26
        let tri_cfg = SpatialFoldConfig {
            mode: SpatialFoldMode::Trifold,
            max_angle_deg: 12.0,
            ..Default::default()
        };
        let wing_inner = compute_spatial_pose(960.0 - 960.0 * 0.30, 520.0, wl, wt, ww, wh, &tri_cfg, 0.0, 1.0);
        let wing_outer = compute_spatial_pose(960.0 - 960.0 * 0.85, 520.0, wl, wt, ww, wh, &tri_cfg, 0.0, 1.0);
        assert!((wing_inner.yaw_deg - 12.0).abs() < 1e-4);
        assert!((wing_outer.yaw_deg - 12.0).abs() < 1e-4);
    }

    #[test]
    fn dcomp_projection_geometry_and_exact_unproject_roundtrip() {
        let (w, h) = (320.0f32, 200.0f32);
        let (px, py) = (w * 0.5, h * 0.5);

        // Identity threshold returns None
        assert!(build_dcomp_fold_matrix(px, py, w, h, 0.01, -0.02).is_none());

        // Left wing (yaw > 0): left edge projected height > right edge projected height
        let m_left = build_dcomp_fold_matrix(px, py, w, h, 10.0, 0.0).expect("left matrix");
        let (tl_x, tl_y) = project_point_2d(&m_left, 0.0, 0.0);
        let (bl_x, bl_y) = project_point_2d(&m_left, 0.0, h);
        let (tr_x, tr_y) = project_point_2d(&m_left, w, 0.0);
        let (br_x, br_y) = project_point_2d(&m_left, w, h);
        let left_h = bl_y - tl_y;
        let right_h = br_y - tr_y;
        assert!(
            left_h > right_h + 6.0,
            "left wing must make left edge taller than right: left_h={left_h}, right_h={right_h}"
        );
        // Pivot stays invariant
        let (pcx, pcy) = project_point_2d(&m_left, px, py);
        assert!((pcx - px).abs() < 1e-4 && (pcy - py).abs() < 1e-4);
        let _ = (tl_x, bl_x, tr_x, br_x);

        // Top zone (pitch < 0): top edge projected width > bottom edge projected width
        let m_top = build_dcomp_fold_matrix(px, py, w, h, 0.0, -6.0).expect("top matrix");
        let (t0x, _) = project_point_2d(&m_top, 0.0, 0.0);
        let (t1x, _) = project_point_2d(&m_top, w, 0.0);
        let (b0x, _) = project_point_2d(&m_top, 0.0, h);
        let (b1x, _) = project_point_2d(&m_top, w, h);
        let top_w = t1x - t0x;
        let bot_w = b1x - b0x;
        assert!(
            top_w > bot_w + 3.0,
            "top zone must make top edge wider than bottom: top_w={top_w}, bot_w={bot_w}"
        );

        // Combined yaw + pitch round-trip unprojection error < 1e-3 across all test points
        let m_combo = build_dcomp_fold_matrix(px, py, w, h, -12.5, 4.75).expect("combo matrix");
        for &(x, y) in &[
            (0.0, 0.0),
            (w, 0.0),
            (w, h),
            (0.0, h),
            (px, py),
            (47.3, 138.9),
            (271.5, 29.2),
        ] {
            let (sx, sy) = project_point_2d(&m_combo, x, y);
            let (ux, uy) = unproject_point_2d(&m_combo, sx, sy).expect("unproject failed");
            assert!(
                (ux - x).abs() < 1e-3 && (uy - y).abs() < 1e-3,
                "round-trip error at ({x}, {y}) -> ({sx}, {sy}) -> ({ux}, {uy})"
            );
        }

        // Fold padding non-zero when angled, zero when flat
        assert_eq!(compute_fold_padding(w, h, 0.0), (0, 0));
        let (pad_x, pad_y) = compute_fold_padding(w, h, 10.0);
        assert!(pad_x >= 4 && pad_x <= 48 && pad_y >= 4 && pad_y <= 48, "pad=({pad_x},{pad_y})");
    }

    #[test]
    fn prismatic_rim_directional_projection_and_luminance_coupling() {
        // Top-left card: yaw > 0, pitch < 0 -> projects dispersion toward right (+x) and bottom (+y)
        let tl_params = PrismaticRimParams {
            intensity: 0.85,
            hover_boost: 0.0,
            yaw_deg: 10.0,
            pitch_deg: -3.8,
            norm_x: -0.8,
            norm_y: -0.8,
            vector_rim_mode: false,
        };
        let tl_right = eval_prismatic_rim(1.0, 0.0, 0.25, 0.55, &tl_params);
        let tl_bottom = eval_prismatic_rim(0.0, 1.0, 0.50, 0.55, &tl_params);
        let tl_top = eval_prismatic_rim(0.0, -1.0, 0.0, 0.55, &tl_params);
        let tl_left = eval_prismatic_rim(-1.0, 0.0, 0.75, 0.55, &tl_params);

        assert!(
            tl_right.chroma_weight > tl_left.chroma_weight + 0.40,
            "top-left must project onto right edge, keeping left clean: right={tl_right:?}, left={tl_left:?}"
        );
        assert!(
            tl_bottom.chroma_weight > tl_top.chroma_weight + 0.20,
            "top-left must project onto bottom edge, keeping top clean: bottom={tl_bottom:?}, top={tl_top:?}"
        );
        assert!(
            tl_left.neutral_weight > tl_right.neutral_weight,
            "backlit left edge must stay neutral silver-white glass"
        );

        // Top-right card mirrors horizontally: left & bottom > right & top
        let tr_params = PrismaticRimParams {
            intensity: 0.85,
            hover_boost: 0.0,
            yaw_deg: -10.0,
            pitch_deg: -3.8,
            norm_x: 0.8,
            norm_y: -0.8,
            vector_rim_mode: false,
        };
        let tr_left = eval_prismatic_rim(-1.0, 0.0, 0.75, 0.55, &tr_params);
        let tr_right = eval_prismatic_rim(1.0, 0.0, 0.25, 0.55, &tr_params);
        assert!(
            tr_left.chroma_weight > tr_right.chroma_weight + 0.40,
            "top-right must mirror dispersion onto left edge: left={tr_left:?}, right={tr_right:?}"
        );

        // Dark background attenuates additive glow; bright background activates subtractive crystal filter
        let dark = eval_prismatic_rim(1.0, 0.0, 0.25, 0.08, &tl_params);
        let bright = eval_prismatic_rim(1.0, 0.0, 0.25, 0.92, &tl_params);
        assert!(
            dark.chroma_weight < bright.chroma_weight * 0.72,
            "dark bg must attenuate prismatic glow: dark={dark:?}, bright={bright:?}"
        );
        assert_eq!(dark.subtractive_tint, 0.0);
        assert!(
            bright.subtractive_tint > 0.20,
            "bright bg must engage subtractive cut-crystal tint: bright={bright:?}"
        );

        // Disabled params yield zero chroma & zero subtractive tint
        let off = eval_prismatic_rim(1.0, 0.0, 0.25, 0.9, &PrismaticRimParams::disabled());
        assert_eq!(off.chroma_weight, 0.0);
        assert_eq!(off.subtractive_tint, 0.0);
        assert_eq!(off.neutral_weight, 1.0);
    }

    #[test]
    fn stacked_wing_cards_have_parallel_seamless_gap() {
        let (wl, wt, ww, wh) = (0.0f32, 0.0f32, 1920.0f32, 1040.0f32);
        let yaw = 12.0f32;
        let card_x = 16.0f32;
        let card_w = 300.0f32;
        let gap = 14.0f32;

        // Top stacked card: y = 20..260; second stacked card: y = 274..514 (14px gap)
        let top_y = 20.0f32;
        let top_h = 240.0f32;
        let mid_y = top_y + top_h + gap; // 274.0
        let mid_h = 240.0f32;

        let m_top = build_dcomp_wing_fold_matrix(card_x, top_y, wl, wt, ww, wh, yaw).expect("top wing matrix");
        let m_mid = build_dcomp_wing_fold_matrix(card_x, mid_y, wl, wt, ww, wh, yaw).expect("mid wing matrix");

        // Convert projected local visual coords back to screen coords
        let proj_screen = |m: &Matrix4x4, sl: f32, st: f32, lx: f32, ly: f32| -> (f32, f32) {
            let (px, py) = project_point_2d(m, lx, ly);
            (sl + px, st + py)
        };

        let (_, top_outer_top_y) = proj_screen(&m_top, card_x, top_y, 0.0, 0.0);
        let (_, top_inner_top_y) = proj_screen(&m_top, card_x, top_y, card_w, 0.0);
        let (_, top_outer_bot_y) = proj_screen(&m_top, card_x, top_y, 0.0, top_h);
        let (_, top_inner_bot_y) = proj_screen(&m_top, card_x, top_y, card_w, top_h);

        let (_, mid_outer_top_y) = proj_screen(&m_mid, card_x, mid_y, 0.0, 0.0);
        let (_, mid_inner_top_y) = proj_screen(&m_mid, card_x, mid_y, card_w, 0.0);
        let (_, mid_outer_bot_y) = proj_screen(&m_mid, card_x, mid_y, 0.0, mid_h);
        let (_, mid_inner_bot_y) = proj_screen(&m_mid, card_x, mid_y, card_w, mid_h);
        assert!(
            (mid_inner_bot_y - mid_outer_bot_y).abs() < 1.0,
            "edge near vertical screen midline must stay nearly horizontal"
        );

        // 1. Outer left hinge stays flush at Z = 0 -> exact 14px outer gap
        let outer_gap = mid_outer_top_y - top_outer_bot_y;
        assert!((outer_gap - gap).abs() < 1e-3, "outer hinge gap drifted: {outer_gap}");

        // 2. Inner right edge seam must stay strictly positive AND <= 14px (natural 1-point foreshortening,
        //    NEVER widening into an ugly wedge gap!)
        let inner_gap = mid_inner_top_y - top_inner_bot_y;
        assert!(
            inner_gap > 11.0 && inner_gap <= gap + 1e-4,
            "inner seam opened into wedge gap or collapsed: inner_gap={inner_gap} (expected ~13.3..=14.0)"
        );

        // 3. Top card's top-edge vertical drop must be strictly steeper than mid card's top-edge drop
        let top_edge_drop = top_inner_top_y - top_outer_top_y;
        let mid_edge_drop = mid_inner_top_y - mid_outer_top_y;
        assert!(
            top_edge_drop > mid_edge_drop + 5.0 && top_edge_drop > 14.0,
            "top card must tilt steeper toward center than mid card: top_drop={top_edge_drop}, mid_drop={mid_edge_drop}"
        );

        // 4. Right-wing mirror check + exact unproject_point_2d round-trip (< 1e-3)
        let right_x = ww - 16.0 - card_w;
        let m_right = build_dcomp_wing_fold_matrix(right_x, top_y, wl, wt, ww, wh, -yaw).expect("right wing matrix");
        let (_, r_outer_top_y) = proj_screen(&m_right, right_x, top_y, card_w, 0.0);
        let (_, r_inner_top_y) = proj_screen(&m_right, right_x, top_y, 0.0, 0.0);
        let right_top_drop = r_inner_top_y - r_outer_top_y;
        assert!(
            (right_top_drop - top_edge_drop).abs() < 1e-3,
            "left/right wings must mirror symmetrically: left={top_edge_drop}, right={right_top_drop}"
        );

        for (m, label) in [(&m_top, "left_top"), (&m_right, "right_top")] {
            for &(lx, ly) in &[(0.0, 0.0), (card_w, 0.0), (card_w, top_h), (0.0, top_h), (147.2, 93.8)] {
                let (sx, sy) = project_point_2d(m, lx, ly);
                let (ux, uy) = unproject_point_2d(m, sx, sy).expect("wing unproject failed");
                assert!(
                    (ux - lx).abs() < 1e-3 && (uy - ly).abs() < 1e-3,
                    "{label} round-trip error at ({lx},{ly}) -> ({sx},{sy}) -> ({ux},{uy})"
                );
            }
        }

        // 5. Padding is zero when flat, and strictly covers all projected corners (zero clipping) when folded
        assert_eq!(compute_wing_fold_padding(card_x, top_y, card_w, top_h, wl, wt, ww, wh, 0.0), (0, 0));
        let (px, py) = compute_wing_fold_padding(card_x, top_y, card_w, top_h, wl, wt, ww, wh, yaw);
        assert!(px >= 4 && px <= 48 && py >= 4 && py <= 48, "unexpected wing pad=({px},{py})");
        for &(lx, ly) in &[(0.0, 0.0), (card_w, 0.0), (card_w, top_h), (0.0, top_h)] {
            let (sx, sy) = project_point_2d(&m_top, lx, ly);
            assert!(
                sx >= -(px as f32) && sx <= card_w + px as f32 && sy >= -(py as f32) && sy <= top_h + py as f32,
                "wing pad ({px},{py}) clips projected corner ({sx},{sy})"
            );
        }
    }

    #[test]
    fn supersampled_2x_fold_matrix_matches_logical_projection_exactly() {
        let (wl, wt, ww, wh) = (0.0f32, 0.0f32, 1920.0f32, 1040.0f32);
        let m_fold = build_dcomp_wing_fold_matrix(16.0, 24.0, wl, wt, ww, wh, 12.0).expect("wing matrix");
        let m_ss2 = supersampled_fold_matrix(2.0, &m_fold);
        let m_explicit = mul_mat4(&scale_4x4(0.5, 0.5, 1.0), &m_fold);
        assert_eq!(m_ss2.M11, m_explicit.M11);
        assert_eq!(m_ss2.M41, m_explicit.M41);

        for &(lx, ly) in &[
            (0.0f32, 0.0f32),
            (300.0, 0.0),
            (300.0, 240.0),
            (0.0, 240.0),
            (137.5, 88.25),
            (281.0, 199.75),
        ] {
            let (sx1, sy1) = project_point_2d(&m_fold, lx, ly);
            let (sx2, sy2) = project_point_2d(&m_ss2, 2.0 * lx, 2.0 * ly);
            assert!(
                (sx1 - sx2).abs() < 1e-4 && (sy1 - sy2).abs() < 1e-4,
                "2x SSAA projection mismatch at ({lx},{ly}): 1x=({sx1},{sy1}), 2x=({sx2},{sy2})"
            );
        }
    }

    #[test]
    fn mirrored_left_right_wing_cards_are_mathematically_symmetric_at_any_margin() {
        let (wl, wt, ww, wh) = (120.0f32, 40.0f32, 1920.0f32, 1040.0f32);
        let work_center_x = wl + ww * 0.5;
        let card_w = 320.0f32;
        let card_h = 260.0f32;
        let card_top = wt + 48.0;
        let yaw = 12.0f32;

        let mut baseline_inner_h: Option<f32> = None;

        for margin in [16.0f32, 34.0, 180.0] {
            let left_card_x = wl + margin;
            let right_card_x = wl + ww - margin - card_w;

            let (l_px, l_py) =
                compute_wing_fold_padding(left_card_x, card_top, card_w, card_h, wl, wt, ww, wh, yaw);
            let (r_px, r_py) = compute_wing_fold_padding(
                right_card_x,
                card_top,
                card_w,
                card_h,
                wl,
                wt,
                ww,
                wh,
                -yaw,
            );
            assert_eq!(
                (l_px, l_py),
                (r_px, r_py),
                "padding must mirror identically at margin={margin}"
            );

            let l_surf_x = left_card_x - l_px as f32;
            let l_surf_y = card_top - l_py as f32;
            let r_surf_x = right_card_x - r_px as f32;
            let r_surf_y = card_top - r_py as f32;

            let m_left = build_dcomp_wing_fold_matrix_for_card(
                l_surf_x,
                l_surf_y,
                left_card_x,
                card_w,
                wl,
                wt,
                ww,
                wh,
                yaw,
            )
            .expect("left card wing matrix");
            let m_right = build_dcomp_wing_fold_matrix_for_card(
                r_surf_x,
                r_surf_y,
                right_card_x,
                card_w,
                wl,
                wt,
                ww,
                wh,
                -yaw,
            )
            .expect("right card wing matrix");

            let proj_left = |cx: f32, cy: f32| -> (f32, f32) {
                let (px, py) = project_point_2d(&m_left, cx + l_px as f32, cy + l_py as f32);
                assert!(
                    px >= 0.0 && px <= card_w + 2.0 * l_px as f32 && py >= 0.0 && py <= card_h + 2.0 * l_py as f32,
                    "left projected corner ({px},{py}) clipped at margin={margin}"
                );
                (l_surf_x + px, l_surf_y + py)
            };
            let proj_right = |cx: f32, cy: f32| -> (f32, f32) {
                let (px, py) = project_point_2d(&m_right, cx + r_px as f32, cy + r_py as f32);
                assert!(
                    px >= 0.0 && px <= card_w + 2.0 * r_px as f32 && py >= 0.0 && py <= card_h + 2.0 * r_py as f32,
                    "right projected corner ({px},{py}) clipped at margin={margin}"
                );
                (r_surf_x + px, r_surf_y + py)
            };

            // 1. All 4 mirrored corner pairs must satisfy left_x + right_x == 2 * work_center_x (< 0.1px)
            //    and identical projected Y
            let corner_pairs = [
                ((0.0, 0.0), (card_w, 0.0)),
                ((card_w, 0.0), (0.0, 0.0)),
                ((card_w, card_h), (0.0, card_h)),
                ((0.0, card_h), (card_w, card_h)),
            ];
            for &((lcx, lcy), (rcx, rcy)) in &corner_pairs {
                let (lx, ly) = proj_left(lcx, lcy);
                let (rx, ry) = proj_right(rcx, rcy);
                assert!(
                    ((lx + rx) - 2.0 * work_center_x).abs() < 0.1,
                    "mirror X broken at margin={margin}: lx={lx}, rx={rx}, 2*cx={}",
                    2.0 * work_center_x
                );
                assert!(
                    (ly - ry).abs() < 0.1,
                    "mirror Y broken at margin={margin}: ly={ly}, ry={ry}"
                );
            }

            // 2. Projected top/bottom widths and outer/inner heights must match exactly
            let (ltl_x, ltl_y) = proj_left(0.0, 0.0);
            let (ltr_x, ltr_y) = proj_left(card_w, 0.0);
            let (lbl_x, lbl_y) = proj_left(0.0, card_h);
            let (lbr_x, lbr_y) = proj_left(card_w, card_h);

            let (rtl_x, rtl_y) = proj_right(0.0, 0.0);
            let (rtr_x, rtr_y) = proj_right(card_w, 0.0);
            let (rbl_x, rbl_y) = proj_right(0.0, card_h);
            let (rbr_x, rbr_y) = proj_right(card_w, card_h);

            let left_top_w = ltr_x - ltl_x;
            let right_top_w = rtr_x - rtl_x;
            let left_bot_w = lbr_x - lbl_x;
            let right_bot_w = rbr_x - rbl_x;
            assert!(
                (left_top_w - right_top_w).abs() < 0.1,
                "projected top width mismatch at margin={margin}: L={left_top_w}, R={right_top_w}"
            );
            assert!(
                (left_bot_w - right_bot_w).abs() < 0.1,
                "projected bottom width mismatch at margin={margin}: L={left_bot_w}, R={right_bot_w}"
            );

            // 3. Outer & inner heights mirror identically across left/right wings; at the shared wing
            //    hinge (margin=16) outer height == card_h, and moving inward foreshortens monotonically
            //    along the single coplanar wing plane.
            let left_outer_h = lbl_y - ltl_y;
            let right_outer_h = rbr_y - rtr_y;
            let left_inner_h = lbr_y - ltr_y;
            let right_inner_h = rbl_y - rtl_y;
            if (margin - 16.0).abs() < 0.1 {
                assert!((left_outer_h - card_h).abs() < 0.1, "hinge outer edge shrank: {left_outer_h}");
                assert!((right_outer_h - card_h).abs() < 0.1, "right hinge outer edge shrank: {right_outer_h}");
            }
            assert!((left_outer_h - right_outer_h).abs() < 0.1);
            assert!((left_inner_h - right_inner_h).abs() < 0.1);
            if let Some(prev_ih) = baseline_inner_h {
                assert!(
                    left_inner_h < prev_ih,
                    "shared wing plane must foreshorten monotonically inward: margin={margin}, inner_h={left_inner_h}, prev={prev_ih}"
                );
            }
            baseline_inner_h = Some(left_inner_h);
        }
    }

    #[test]
    fn horizontally_adjacent_wing_cards_share_collinear_top_edge_and_no_clip() {
        let (wl, wt, ww, wh) = (0.0f32, 0.0f32, 1920.0f32, 1040.0f32);
        let yaw = 10.0f32;
        let card_w = 302.0f32;
        let card_h = 224.0f32;
        let card_y = 18.0f32;
        let col1_x = wl + 18.0;
        let col2_x = wl + 330.0;

        let project_card_top = |cx: f32| -> ((f32, f32), (f32, f32)) {
            let (px, py) = compute_wing_fold_padding(cx, card_y, card_w, card_h, wl, wt, ww, wh, yaw);
            let sx0 = cx - px as f32;
            let sy0 = card_y - py as f32;
            let m = build_dcomp_wing_fold_matrix_for_card(
                sx0, sy0, cx, card_w, wl, wt, ww, wh, yaw,
            )
            .expect("wing fold matrix");
            // Verify all 4 corners stay strictly inside the padded surface (zero HWND clipping)
            for &(lx, ly) in &[(0.0, 0.0), (card_w, 0.0), (card_w, card_h), (0.0, card_h)] {
                let (qx, qy) = project_point_2d(&m, lx + px as f32, ly + py as f32);
                assert!(
                    qx >= 0.0 && qx <= card_w + 2.0 * px as f32 && qy >= 0.0 && qy <= card_h + 2.0 * py as f32,
                    "card at x={cx} clipped at corner ({lx},{ly}) -> ({qx},{qy}) with pad=({px},{py})"
                );
            }
            let (tlx, tly) = project_point_2d(&m, px as f32, py as f32);
            let (trx, try_) = project_point_2d(&m, card_w + px as f32, py as f32);
            ((sx0 + tlx, sy0 + tly), (sx0 + trx, sy0 + try_))
        };

        let (c1_tl, c1_tr) = project_card_top(col1_x);
        let (c2_tl, c2_tr) = project_card_top(col2_x);

        // Perpendicular distance from any point P to the line through c1_tl -> c2_tr must be < 0.5px
        let dx = c2_tr.0 - c1_tl.0;
        let dy = c2_tr.1 - c1_tl.1;
        let len = (dx * dx + dy * dy).sqrt();
        assert!(len > 100.0);
        for (label, pt) in [("c1_tl", c1_tl), ("c1_tr", c1_tr), ("c2_tl", c2_tl), ("c2_tr", c2_tr)] {
            let perp = ((pt.0 - c1_tl.0) * dy - (pt.1 - c1_tl.1) * dx).abs() / len;
            assert!(
                perp < 0.5,
                "{label}={pt:?} deviates {perp:.4}px from shared wing top line ({c1_tl:?} -> {c2_tr:?})"
            );
        }

        // Also verify col 3 at 18 deg never clips
        let col3_x = wl + 642.0;
        let (p3x, p3y) = compute_wing_fold_padding(col3_x, card_y, card_w, card_h, wl, wt, ww, wh, 18.0);
        let s3x = col3_x - p3x as f32;
        let s3y = card_y - p3y as f32;
        let m3 = build_dcomp_wing_fold_matrix_for_card(s3x, s3y, col3_x, card_w, wl, wt, ww, wh, 18.0)
            .expect("col3 matrix");
        for &(lx, ly) in &[(0.0, 0.0), (card_w, 0.0), (card_w, card_h), (0.0, card_h)] {
            let (qx, qy) = project_point_2d(&m3, lx + p3x as f32, ly + p3y as f32);
            assert!(
                qx >= 0.0 && qx <= card_w + 2.0 * p3x as f32 && qy >= 0.0 && qy <= card_h + 2.0 * p3y as f32,
                "col3 card at 18deg clipped at ({lx},{ly}) -> ({qx},{qy}) with pad=({p3x},{p3y})"
            );
        }
    }

    #[test]
    fn interactive_fold_matrix_matches_base_when_hover_is_zero() {
        let (wl, wt, ww, wh) = (0.0f32, 0.0f32, 1920.0f32, 1040.0f32);
        let card_w = 300.0f32;
        let card_h = 220.0f32;
        let card_x = 18.0f32;
        let card_y = 24.0f32;
        let yaw = 10.0f32;
        let (px, py) = compute_wing_fold_padding(card_x, card_y, card_w, card_h, wl, wt, ww, wh, yaw);
        let sx0 = card_x - px as f32;
        let sy0 = card_y - py as f32;

        let base = build_dcomp_wing_fold_matrix_for_card(
            sx0, sy0, card_x, card_w, wl, wt, ww, wh, yaw,
        )
        .expect("base wing matrix");
        let base_arr = mat4_to_array(&base);

        let interactive = build_dcomp_wing_fold_matrix_for_card_interactive(
            sx0, sy0, card_x, card_y, card_w, card_h, wl, wt, ww, wh, yaw, 0.0, 0.0, 1.0,
        );
        assert_eq!(interactive, base_arr);
    }

    #[test]
    fn interactive_fold_matrix_with_micro_tilt_stays_inside_padding() {
        let (wl, wt, ww, wh) = (0.0f32, 0.0f32, 1920.0f32, 1040.0f32);
        let card_w = 300.0f32;
        let card_h = 220.0f32;
        let card_x = 18.0f32;
        let card_y = 24.0f32;
        let yaw = 10.0f32;
        let (px, py) = compute_wing_fold_padding(card_x, card_y, card_w, card_h, wl, wt, ww, wh, yaw);
        let sx0 = card_x - px as f32;
        let sy0 = card_y - py as f32;

        let to_mat4 = |a: [f32; 16]| Matrix4x4 {
            M11: a[0],  M12: a[1],  M13: a[2],  M14: a[3],
            M21: a[4],  M22: a[5],  M23: a[6],  M24: a[7],
            M31: a[8],  M32: a[9],  M33: a[10], M34: a[11],
            M41: a[12], M42: a[13], M43: a[14], M44: a[15],
        };

        for &hy in &[-1.8f32, 1.8f32] {
            for &hp in &[-1.8f32, 1.8f32] {
                let arr = build_dcomp_wing_fold_matrix_for_card_interactive(
                    sx0, sy0, card_x, card_y, card_w, card_h, wl, wt, ww, wh, yaw, hy, hp, 1.008,
                );
                let mat = to_mat4(arr);
                for &(lx, ly) in &[(0.0, 0.0), (card_w, 0.0), (card_w, card_h), (0.0, card_h)] {
                    let (qx, qy) = project_point_2d(&mat, lx + px as f32, ly + py as f32);
                    assert!(
                        qx >= 6.0
                            && qx <= card_w + 2.0 * px as f32 - 6.0
                            && qy >= 6.0
                            && qy <= card_h + 2.0 * py as f32 - 6.0,
                        "micro-tilt (hy={hy}, hp={hp}) left insufficient rim clearance at ({lx},{ly}) -> ({qx},{qy}) with pad=({px},{py})"
                    );
                    // Projected outer-wing card + 6px rim halo must stay inside work_left on screen
                    let screen_x = sx0 + qx;
                    assert!(
                        screen_x - 6.0 >= wl,
                        "outer-wing projected rim left {} extended past work_left {wl} (hy={hy}, hp={hp}, pad_x={px})",
                        screen_x - 6.0
                    );
                }
            }
        }
    }
}
