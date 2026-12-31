//! GPU texture upload for Wallpaper Engine `.tex` files with zero-CPU-decompression
//! hardware BC1/BC2/BC3 VRAM upload when `wgpu::Features::TEXTURE_COMPRESSION_BC` is available.

use frame_pkg::{TEX_FLAG_CLAMP_UVS, TEX_FLAG_NO_INTERPOLATION, TexFile, TexFormat};

use crate::context::GpuContext;
use crate::error::{RenderError, Result};

/// GPU-resident texture + sampler pair with WE padding UV scaling metadata.
pub struct GpuTexture {
    /// Underlying `wgpu::Texture` (kept alive for `view`).
    pub texture: wgpu::Texture,
    /// Default 2D texture view.
    pub view: wgpu::TextureView,
    /// Sampler configured according to `.tex` flags (nearest/linear, clamp/repeat).
    pub sampler: wgpu::Sampler,
    /// Uploaded GPU texture dimensions `(width, height)`.
    pub texture_size: (u32, u32),
    /// Visible logical image dimensions `(image_width, image_height)`.
    pub image_size: (u32, u32),
    /// Size before any reduction, for layers that take their size from the texture.
    pub natural_size: (u32, u32),
    /// UV scale factor `[image_width / texture_width, image_height / texture_height]`
    /// to crop away WE's power-of-two texture padding in shaders (`g_Texture0Resolution`).
    pub uv_scale: [f32; 2],
    /// True if uploaded directly as hardware BC1/BC2/BC3 blocks (zero CPU decompression).
    pub is_bc_compressed: bool,
    /// Active `wgpu::TextureFormat`.
    pub format: wgpu::TextureFormat,
    /// Wallpaper Engine `TEXI` format ID (`0=Rgba8888`, `4=Dxt5`, `6=Dxt3`, `7=Dxt1`, `8=Rg88`, `9=R8`).
    pub we_format_id: u32,
}

impl GpuTexture {
    /// Creates a 1×1 solid RGBA8 fallback texture (e.g. white or transparent black).
    #[must_use]
    pub fn solid_rgba(gpu: &GpuContext, rgba: [u8; 4], label: &str) -> Self {
        let texture = gpu.device().create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        gpu.queue().write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: Some(1),
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let sampler = create_sampler(gpu.device(), 0, label);
        Self {
            texture,
            view,
            sampler,
            texture_size: (1, 1),
            image_size: (1, 1),
            natural_size: (1, 1),
            uv_scale: [1.0, 1.0],
            is_bc_compressed: false,
            format: wgpu::TextureFormat::Rgba8Unorm,
            we_format_id: 0,
        }
    }

    /// Creates a procedural soft radial Gaussian glow RGBA8 texture (white RGB, smooth radial alpha
    /// fading cleanly to 0 at edges) used as the missing-texture fallback for particle systems so
    /// stock-WE-dependent particles never degenerate into harsh solid squares when WE `assets/`
    /// is unavailable.
    #[must_use]
    pub fn soft_radial_glow(gpu: &GpuContext, size: u32, label: &str) -> Self {
        let dim = size.clamp(16, 256);
        let mut rgba = vec![0u8; (dim as usize) * (dim as usize) * 4];
        let half = (dim as f32) * 0.5;
        let edge_exp = (-4.5_f32).exp();
        let norm = 1.0 / (1.0 - edge_exp);
        for y in 0..dim {
            let dy = (y as f32 + 0.5 - half) / half;
            for x in 0..dim {
                let dx = (x as f32 + 0.5 - half) / half;
                let r2 = dx * dx + dy * dy;
                let alpha = if r2 >= 1.0 {
                    0.0
                } else {
                    (((-4.5_f32 * r2).exp() - edge_exp) * norm).clamp(0.0, 1.0)
                };
                let idx = ((y * dim + x) as usize) * 4;
                rgba[idx] = 255;
                rgba[idx + 1] = 255;
                rgba[idx + 2] = 255;
                rgba[idx + 3] = (alpha * 255.0).round() as u8;
            }
        }
        Self::from_rgba_pixels(gpu, dim, dim, &rgba, TEX_FLAG_CLAMP_UVS, label)
    }

    /// Creates an uncompressed `Rgba8Unorm` GPU texture from tightly packed RGBA8 pixels
    /// (used for dynamic video-backed `.tex` frames updated via `queue.write_texture`).
    #[must_use]
    pub fn from_rgba_pixels(
        gpu: &GpuContext,
        width: u32,
        height: u32,
        rgba: &[u8],
        flags_raw: u32,
        label: &str,
    ) -> Self {
        let w = width.max(1);
        let h = height.max(1);
        let texture = gpu.device().create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let expected = (w as usize) * (h as usize) * 4;
        if rgba.len() >= expected {
            gpu.queue().write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &rgba[..expected],
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(w * 4),
                    rows_per_image: Some(h),
                },
                wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
            );
        }
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let sampler = create_sampler(gpu.device(), flags_raw, label);
        Self {
            texture,
            view,
            sampler,
            texture_size: (w, h),
            image_size: (w, h),
            natural_size: (w, h),
            uv_scale: [1.0, 1.0],
            is_bc_compressed: false,
            format: wgpu::TextureFormat::Rgba8Unorm,
            we_format_id: 0,
        }
    }

    /// Creates an uncompressed `Rgba8Unorm` GPU texture usable as both a sampled texture and a
    /// render-pass target (for GPU `NV12 -> RGBA8` conversion of embedded MP4 `.tex` videos),
    /// reduced to `max_dim` on its longest side.
    #[must_use]
    pub fn video_target(
        gpu: &GpuContext,
        width: u32,
        height: u32,
        flags_raw: u32,
        label: &str,
        max_dim: Option<u32>,
    ) -> Self {
        let natural_size = (width.max(1), height.max(1));
        let (w, h) = reduced_size(natural_size.0, natural_size.1, max_dim);
        let texture = gpu.device().create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let sampler = create_sampler(gpu.device(), flags_raw, label);
        Self {
            texture,
            view,
            sampler,
            texture_size: (w, h),
            image_size: (w, h),
            natural_size,
            uv_scale: [1.0, 1.0],
            is_bc_compressed: false,
            format: wgpu::TextureFormat::Rgba8Unorm,
            we_format_id: 0,
        }
    }

    /// Uploads a parsed `.tex` file directly into GPU VRAM without downscaling.
    pub fn from_tex_file(gpu: &GpuContext, tex: &TexFile, label: &str) -> Result<Self> {
        Self::from_tex_file_capped(gpu, tex, label, None)
    }

    /// Uploads a parsed `.tex` file into GPU VRAM, optionally downscaling oversized
    /// uncompressed non-spritesheet textures to `max_uncompressed_dim` (e.g., monitor
    /// width/height) to slash VRAM and DX12 staging memory on 4K backgrounds displayed
    /// on 1080p monitors. Hardware-compressed BC1/BC2/BC3 textures are uploaded zero-copy.
    pub fn from_tex_file_capped(
        gpu: &GpuContext,
        tex: &TexFile,
        label: &str,
        max_uncompressed_dim: Option<u32>,
    ) -> Result<Self> {
        Self::from_tex_image_capped(gpu, tex, 0, label, max_uncompressed_dim)
    }

    /// Uploads a specific atlas image page (`image_index`, e.g. multi-page `TEXS` spritesheets)
    /// from a parsed `.tex` file directly into GPU VRAM with zero-copy BC1/BC2/BC3 upload.
    pub fn from_tex_image_capped(
        gpu: &GpuContext,
        tex: &TexFile,
        image_index: usize,
        label: &str,
        max_uncompressed_dim: Option<u32>,
    ) -> Result<Self> {
        if tex.is_video_mp4 || tex.video_mp4_bytes().is_some() {
            tracing::warn!(
                label,
                "embedded MP4 video texture cannot be uploaded as static texture; using transparent placeholder"
            );
            let mut placeholder = Self::solid_rgba(gpu, [0, 0, 0, 0], label);
            let nat_w = tex.header.image_width.max(tex.header.texture_width).max(1);
            let nat_h = tex.header.image_height.max(tex.header.texture_height).max(1);
            placeholder.natural_size = (nat_w, nat_h);
            return Ok(placeholder);
        }
        let img = tex
            .images
            .get(image_index)
            .or_else(|| tex.images.first())
            .ok_or_else(|| RenderError::TextureUpload(format!("`{label}` has no images")))?;
        let mip = img
            .mipmaps
            .first()
            .ok_or_else(|| RenderError::TextureUpload(format!("`{label}` has no mipmaps")))?;

        let raw_gpu = tex.free_image_format < 0;
        let bc_ok = gpu.supports_bc_compression();
        let mip_w = mip.width.max(1);
        let mip_h = mip.height.max(1);
        let img_w = tex.header.image_width.clamp(1, mip_w);
        let img_h = tex.header.image_height.clamp(1, mip_h);

        // Attempt zero-copy direct BC1/BC2/BC3 upload first for maximum VRAM efficiency.
        if raw_gpu
            && bc_ok
            && mip_w.is_multiple_of(4)
            && mip_h.is_multiple_of(4)
            && let Some((wgpu_fmt, block_bytes)) = match tex.header.format {
                TexFormat::Dxt1 => Some((wgpu::TextureFormat::Bc1RgbaUnorm, 8u32)),
                TexFormat::Dxt3 => Some((wgpu::TextureFormat::Bc2RgbaUnorm, 16u32)),
                TexFormat::Dxt5 => Some((wgpu::TextureFormat::Bc3RgbaUnorm, 16u32)),
                _ => None,
            }
        {
            let blocks_x = mip_w / 4;
            let blocks_y = mip_h / 4;
            let bytes_per_row = blocks_x * block_bytes;
            let expected = (bytes_per_row as usize) * (blocks_y as usize);
            if mip.data.len() >= expected {
                let we_fmt_id = match tex.header.format {
                    TexFormat::Dxt1 => 7,
                    TexFormat::Dxt3 => 6,
                    TexFormat::Dxt5 => 4,
                    _ => 0,
                };
                let mut levels: Vec<(u32, u32, &[u8], u32, u32)> = Vec::new();
                for (lvl, m) in img.mipmaps.iter().enumerate() {
                    let exp_w = (mip_w >> lvl).max(1);
                    let exp_h = (mip_h >> lvl).max(1);
                    let mw = m.width.max(1);
                    let mh = m.height.max(1);
                    if mw != exp_w
                        || mh != exp_h
                        || mw < 4
                        || mh < 4
                        || !mw.is_multiple_of(4)
                        || !mh.is_multiple_of(4)
                    {
                        break;
                    }
                    let bx = mw / 4;
                    let by = mh / 4;
                    let bpr = bx * block_bytes;
                    let need = (bpr as usize) * (by as usize);
                    if m.data.len() < need {
                        break;
                    }
                    levels.push((mw, mh, &m.data[..need], bpr, by));
                }
                if !levels.is_empty() {
                    let mip_dims: Vec<(u32, u32)> =
                        levels.iter().map(|&(mw, mh, _, _, _)| (mw, mh)).collect();
                    if should_skip_bc_mip0(
                        wgpu_fmt,
                        tex.spritesheet.is_some(),
                        max_uncompressed_dim,
                        &mip_dims,
                    ) {
                        let (m1_w, m1_h, _, _, _) = levels[1];
                        let scaled_img_w =
                            ((f64::from(img_w) * f64::from(m1_w) / f64::from(mip_w)).round()
                                as u32)
                                .clamp(1, m1_w);
                        let scaled_img_h =
                            ((f64::from(img_h) * f64::from(m1_h) / f64::from(mip_h)).round()
                                as u32)
                                .clamp(1, m1_h);
                        let mut gpu_tex = upload_raw_2d_mips(
                            gpu,
                            label,
                            wgpu_fmt,
                            (m1_w, m1_h),
                            (scaled_img_w, scaled_img_h),
                            &levels[1..],
                            tex.header.flags_raw,
                            true,
                            we_fmt_id,
                        );
                        // Preserve Mip-0 natural_size and UV padding ratio so layer dimensions
                        // and aspect ratios remain 100% unchanged.
                        gpu_tex.natural_size = (img_w, img_h);
                        gpu_tex.uv_scale = [
                            img_w as f32 / mip_w as f32,
                            img_h as f32 / mip_h as f32,
                        ];
                        return Ok(gpu_tex);
                    }
                    return Ok(upload_raw_2d_mips(
                        gpu,
                        label,
                        wgpu_fmt,
                        (mip_w, mip_h),
                        (img_w, img_h),
                        &levels,
                        tex.header.flags_raw,
                        true,
                        we_fmt_id,
                    ));
                }
            }
        }

        // Direct uncompressed GPU formats (`Rgba8888`, `Rg88`, `R8`).
        if raw_gpu
            && let Some((wgpu_fmt, bpp, we_fmt_id)) = match tex.header.format {
                TexFormat::Rgba8888 => Some((wgpu::TextureFormat::Rgba8Unorm, 4u32, 0u32)),
                TexFormat::Rg88 => Some((wgpu::TextureFormat::Rg8Unorm, 2u32, 8u32)),
                TexFormat::R8 => Some((wgpu::TextureFormat::R8Unorm, 1u32, 9u32)),
                _ => None,
            }
        {
            let bytes_per_row = mip_w * bpp;
            let expected = (bytes_per_row as usize) * (mip_h as usize);
            if mip.data.len() >= expected {
                let mut levels: Vec<(u32, u32, &[u8], u32, u32)> = Vec::new();
                for (lvl, m) in img.mipmaps.iter().enumerate() {
                    let exp_w = (mip_w >> lvl).max(1);
                    let exp_h = (mip_h >> lvl).max(1);
                    let mw = m.width.max(1);
                    let mh = m.height.max(1);
                    if mw != exp_w || mh != exp_h {
                        break;
                    }
                    let bpr = mw * bpp;
                    let need = (bpr as usize) * (mh as usize);
                    if m.data.len() < need {
                        break;
                    }
                    levels.push((mw, mh, &m.data[..need], bpr, mh));
                }
                if !levels.is_empty() {
                    return Ok(upload_raw_2d_mips(
                        gpu,
                        label,
                        wgpu_fmt,
                        (mip_w, mip_h),
                        (img_w, img_h),
                        &levels,
                        tex.header.flags_raw,
                        false,
                        we_fmt_id,
                    ));
                }
            }
        }

        // Fallback: decode embedded PNG/JPEG/GIF/WebP or CPU-decompress BC -> RGBA8.
        let actual_idx = if image_index < tex.images.len() {
            image_index
        } else {
            0
        };
        let decoded = tex
            .decode_image_to_rgba(actual_idx)
            .map_err(|e| RenderError::TextureUpload(format!("decode `{label}`: {e}")))?;
        let orig_w = decoded.width.max(1);
        let orig_h = decoded.height.max(1);
        if let Some(max_dim) = max_uncompressed_dim
            && tex.spritesheet.is_none()
            && orig_w.max(orig_h) > max_dim
            && let Some(img) = image::RgbaImage::from_raw(orig_w, orig_h, decoded.pixels.clone())
        {
            let scale = max_dim as f32 / orig_w.max(orig_h) as f32;
            let new_w = ((orig_w as f32 * scale).round() as u32).max(1);
            let new_h = ((orig_h as f32 * scale).round() as u32).max(1);
            let resized = image::imageops::resize(
                &img,
                new_w,
                new_h,
                image::imageops::FilterType::CatmullRom,
            );
            let mut gpu_tex = upload_raw_2d(
                gpu,
                label,
                wgpu::TextureFormat::Rgba8Unorm,
                (new_w, new_h),
                (new_w, new_h),
                resized.as_raw(),
                new_w * 4,
                new_h,
                tex.header.flags_raw,
                false,
                0,
            );
            gpu_tex.natural_size = (orig_w, orig_h);
            return Ok(gpu_tex);
        }
        Ok(upload_raw_2d(
            gpu,
            label,
            wgpu::TextureFormat::Rgba8Unorm,
            (orig_w, orig_h),
            (orig_w, orig_h),
            &decoded.pixels,
            orig_w * 4,
            orig_h,
            tex.header.flags_raw,
            false,
            0,
        ))
    }

    /// Allocates an off-screen 2D GPU render target usable both as a color attachment
    /// and as a sampled texture in subsequent effect passes (`ClampToEdge` + `Linear`).
    #[must_use]
    pub fn render_target(
        gpu: &GpuContext,
        width: u32,
        height: u32,
        format: wgpu::TextureFormat,
        label: &str,
    ) -> Self {
        let w = width.max(1);
        let h = height.max(1);
        let texture = gpu.device().create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let sampler = create_sampler(gpu.device(), TEX_FLAG_CLAMP_UVS, label);
        Self {
            texture,
            view,
            sampler,
            texture_size: (w, h),
            image_size: (w, h),
            natural_size: (w, h),
            uv_scale: [1.0, 1.0],
            is_bc_compressed: false,
            format,
            we_format_id: 0,
        }
    }

    /// Returns WE's `g_TextureNResolution` vec4:
    /// `(texture_width, texture_height, image_width, image_height)`.
    #[must_use]
    pub const fn we_resolution_vec4(&self) -> [f32; 4] {
        [
            self.texture_size.0 as f32,
            self.texture_size.1 as f32,
            self.image_size.0 as f32,
            self.image_size.1 as f32,
        ]
    }

    /// Returns WE's `g_TextureNTexel` vec4:
    /// `(1.0 / texture_width, 1.0 / texture_height, texture_width, texture_height)`.
    #[must_use]
    pub fn we_texel_vec4(&self) -> [f32; 4] {
        let w = self.texture_size.0.max(1) as f32;
        let h = self.texture_size.1.max(1) as f32;
        [1.0 / w, 1.0 / h, w, h]
    }
}

#[allow(clippy::too_many_arguments)]
fn upload_raw_2d(
    gpu: &GpuContext,
    label: &str,
    format: wgpu::TextureFormat,
    texture_size: (u32, u32),
    image_size: (u32, u32),
    data: &[u8],
    bytes_per_row: u32,
    rows_per_image: u32,
    tex_flags: u32,
    is_bc_compressed: bool,
    we_format_id: u32,
) -> GpuTexture {
    let single = [(
        texture_size.0,
        texture_size.1,
        data,
        bytes_per_row,
        rows_per_image,
    )];
    upload_raw_2d_mips(
        gpu,
        label,
        format,
        texture_size,
        image_size,
        &single,
        tex_flags,
        is_bc_compressed,
        we_format_id,
    )
}

#[allow(clippy::too_many_arguments)]
fn upload_raw_2d_mips(
    gpu: &GpuContext,
    label: &str,
    format: wgpu::TextureFormat,
    texture_size: (u32, u32),
    image_size: (u32, u32),
    levels: &[(u32, u32, &[u8], u32, u32)],
    tex_flags: u32,
    is_bc_compressed: bool,
    we_format_id: u32,
) -> GpuTexture {
    let mip_level_count = (levels.len() as u32).max(1);
    let extent = wgpu::Extent3d {
        width: texture_size.0,
        height: texture_size.1,
        depth_or_array_layers: 1,
    };
    let texture = gpu.device().create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: extent,
        mip_level_count,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let mut staged_bytes: usize = 0;
    for (lvl, &(mw, mh, data, bytes_per_row, rows_per_image)) in levels.iter().enumerate() {
        staged_bytes = staged_bytes.saturating_add(data.len());
        gpu.queue().write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: lvl as u32,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bytes_per_row),
                rows_per_image: Some(rows_per_image),
            },
            wgpu::Extent3d {
                width: mw,
                height: mh,
                depth_or_array_layers: 1,
            },
        );
    }
    gpu.record_texture_upload_bytes(staged_bytes);
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let sampler = create_sampler(gpu.device(), tex_flags, label);
    let uv_scale = [
        image_size.0 as f32 / texture_size.0 as f32,
        image_size.1 as f32 / texture_size.1 as f32,
    ];
    GpuTexture {
        texture,
        view,
        sampler,
        texture_size,
        image_size,
        natural_size: image_size,
        uv_scale,
        is_bc_compressed,
        format,
        we_format_id,
    }
}

/// Returns `true` for hardware block-compressed formats (`BC1`/`BC2`/`BC3`/`BC4`/`BC5`/`BC7`).
#[must_use]
pub(crate) fn is_bc_texture_format(format: wgpu::TextureFormat) -> bool {
    matches!(
        format,
        wgpu::TextureFormat::Bc1RgbaUnorm
            | wgpu::TextureFormat::Bc1RgbaUnormSrgb
            | wgpu::TextureFormat::Bc2RgbaUnorm
            | wgpu::TextureFormat::Bc2RgbaUnormSrgb
            | wgpu::TextureFormat::Bc3RgbaUnorm
            | wgpu::TextureFormat::Bc3RgbaUnormSrgb
            | wgpu::TextureFormat::Bc4RUnorm
            | wgpu::TextureFormat::Bc4RSnorm
            | wgpu::TextureFormat::Bc5RgUnorm
            | wgpu::TextureFormat::Bc5RgSnorm
            | wgpu::TextureFormat::Bc7RgbaUnorm
            | wgpu::TextureFormat::Bc7RgbaUnormSrgb
    )
}

/// Strict zero-noticeable-loss BC Mip-0 skip whitelist.
///
/// Only skips Mip 0 when ALL of the following hold:
/// 1. `format` is a block-compressed format (`BC1`/`BC2`/`BC3`/`BC4`/`BC5`/`BC7`),
/// 2. `max_dim_cap` is `Some(cap)` with `cap > 0`,
/// 3. The texture is NOT a spritesheet (`!is_spritesheet`),
/// 4. At least 2 mip levels exist (`mip_dims.len() >= 2`),
/// 5. Mip 1's longest side is still `>= cap` (`mip1_w.max(mip1_h) >= cap`), so only
///    oversized 4K/8K textures skip Mip 0 and 2K textures are NEVER dropped to 1K.
#[must_use]
pub(crate) fn should_skip_bc_mip0(
    format: wgpu::TextureFormat,
    is_spritesheet: bool,
    max_dim_cap: Option<u32>,
    mip_dims: &[(u32, u32)],
) -> bool {
    if !is_bc_texture_format(format) || is_spritesheet || mip_dims.len() < 2 {
        return false;
    }
    let Some(cap) = max_dim_cap.filter(|&c| c > 0) else {
        return false;
    };
    let (mip1_w, mip1_h) = mip_dims[1];
    mip1_w.max(mip1_h) >= cap
}

/// `width`x`height` reduced to `max_dim` on its longest side.
pub(crate) fn reduced_size(width: u32, height: u32, max_dim: Option<u32>) -> (u32, u32) {
    let (w, h) = (width.max(1), height.max(1));
    let scale = max_dim.map_or(1.0, |max| (max.max(1) as f32 / w.max(h) as f32).min(1.0));
    (
        ((w as f32 * scale).round() as u32).max(1),
        ((h as f32 * scale).round() as u32).max(1),
    )
}

/// Normalizes a texture reference or resolved asset path into a canonical cache key
/// so references differing only by slash direction, leading `/`, or ASCII case share one GPU texture.
#[must_use]
pub(crate) fn normalize_texture_cache_key(path: &str) -> String {
    path.trim()
        .replace('\\', "/")
        .trim_start_matches('/')
        .to_ascii_lowercase()
}

fn create_sampler(device: &wgpu::Device, tex_flags: u32, label: &str) -> wgpu::Sampler {
    let (filter, mipmap_filter) = if (tex_flags & TEX_FLAG_NO_INTERPOLATION) != 0 {
        (wgpu::FilterMode::Nearest, wgpu::MipmapFilterMode::Nearest)
    } else {
        (wgpu::FilterMode::Linear, wgpu::MipmapFilterMode::Linear)
    };
    let address = if (tex_flags & TEX_FLAG_CLAMP_UVS) != 0 {
        wgpu::AddressMode::ClampToEdge
    } else {
        wgpu::AddressMode::Repeat
    };
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some(label),
        address_mode_u: address,
        address_mode_v: address,
        address_mode_w: address,
        mag_filter: filter,
        min_filter: filter,
        mipmap_filter,
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::GpuContextConfig;
    use frame_pkg::{TEX_FLAG_CLAMP_UVS, TexFile, build_synthetic_tex_v3};

    #[test]
    fn uploads_dxt5_tex_directly_as_bc3_or_fallback_rgba() {
        let cfg = GpuContextConfig::default();
        let instance = GpuContext::create_instance(cfg);
        let gpu = GpuContext::new(instance, None, cfg).expect("headless GPU context");

        // 8x8 DXT5 (4 blocks = 64 bytes) with 6x6 visible image size.
        let dxt5_bytes = [255, 0, 0, 0, 0, 0, 0, 0, 0x00, 0xF8, 0x00, 0x00, 0, 0, 0, 0].repeat(4);
        let raw_tex =
            build_synthetic_tex_v3(4, TEX_FLAG_CLAMP_UVS, 8, 8, 6, 6, -1, true, &dxt5_bytes);
        let parsed = TexFile::from_bytes(&raw_tex).expect("parse synthetic DXT5 .tex");
        let uploaded =
            GpuTexture::from_tex_file(&gpu, &parsed, "test-dxt5").expect("upload DXT5 .tex to GPU");

        if gpu.supports_bc_compression() {
            assert!(uploaded.is_bc_compressed);
            assert_eq!(uploaded.format, wgpu::TextureFormat::Bc3RgbaUnorm);
            assert_eq!(uploaded.texture_size, (8, 8));
            assert_eq!(uploaded.image_size, (6, 6));
            assert!((uploaded.uv_scale[0] - 0.75).abs() < 1e-6);
        } else {
            assert!(!uploaded.is_bc_compressed);
            assert_eq!(uploaded.format, wgpu::TextureFormat::Rgba8Unorm);
        }
        gpu.flush_uploads();
    }

    #[test]
    fn texture_cache_key_normalizes_slashes_case_and_leading_slash() {
        assert_eq!(
            normalize_texture_cache_key(" /Materials\\Effects\\Noise.TEX "),
            "materials/effects/noise.tex"
        );
        assert_eq!(
            normalize_texture_cache_key("materials/effects/noise.tex"),
            "materials/effects/noise.tex"
        );
    }

    #[test]
    fn reduced_size_keeps_the_aspect_ratio_and_never_enlarges() {
        assert_eq!(reduced_size(3786, 2718, Some(1440)), (1440, 1034));
        assert_eq!(reduced_size(2160, 3840, Some(1920)), (1080, 1920));
        assert_eq!(reduced_size(1280, 720, Some(1920)), (1280, 720));
        assert_eq!(reduced_size(1280, 720, None), (1280, 720));
    }

    #[test]
    fn bc_mip0_skip_whitelist_rules_and_natural_size_preservation() {
        // 4K BC3 with cap=1536 -> Mip 1 is 2048 >= 1536 -> skips Mip 0.
        assert!(should_skip_bc_mip0(
            wgpu::TextureFormat::Bc3RgbaUnorm,
            false,
            Some(1536),
            &[(4096, 2048), (2048, 1024)],
        ));
        // 4K BC7 also eligible.
        assert!(should_skip_bc_mip0(
            wgpu::TextureFormat::Bc7RgbaUnorm,
            false,
            Some(1536),
            &[(4096, 4096), (2048, 2048)],
        ));
        // 2K BC3 with cap=1536 -> Mip 1 is 1024 < 1536 -> NEVER drop 2K to 1K.
        assert!(!should_skip_bc_mip0(
            wgpu::TextureFormat::Bc3RgbaUnorm,
            false,
            Some(1536),
            &[(2048, 2048), (1024, 1024)],
        ));
        // Spritesheet -> NEVER skip Mip 0.
        assert!(!should_skip_bc_mip0(
            wgpu::TextureFormat::Bc3RgbaUnorm,
            true,
            Some(1536),
            &[(4096, 4096), (2048, 2048)],
        ));
        // Single-mip, disabled cap (None or Some(0)), or non-BC format -> NEVER skip.
        assert!(!should_skip_bc_mip0(
            wgpu::TextureFormat::Bc3RgbaUnorm,
            false,
            Some(1536),
            &[(4096, 4096)],
        ));
        assert!(!should_skip_bc_mip0(
            wgpu::TextureFormat::Bc3RgbaUnorm,
            false,
            None,
            &[(4096, 4096), (2048, 2048)],
        ));
        assert!(!should_skip_bc_mip0(
            wgpu::TextureFormat::Bc3RgbaUnorm,
            false,
            Some(0),
            &[(4096, 4096), (2048, 2048)],
        ));
        assert!(!should_skip_bc_mip0(
            wgpu::TextureFormat::Rgba8Unorm,
            false,
            Some(1536),
            &[(4096, 4096), (2048, 2048)],
        ));

        // End-to-end GPU upload check verifying `natural_size` is preserved from Mip 0.
        let cfg = GpuContextConfig::default();
        let instance = GpuContext::create_instance(cfg);
        let gpu = GpuContext::new(instance, None, cfg).expect("headless GPU context");
        if gpu.supports_bc_compression() {
            let mut tex = TexFile::from_bytes(&build_synthetic_tex_v3(
                7, // DXT1 (BC1, 8 bytes/block)
                TEX_FLAG_CLAMP_UVS,
                16,
                16,
                12,
                10,
                -1,
                false,
                &vec![0u8; (16 / 4) * (16 / 4) * 8],
            ))
            .expect("parse synthetic DXT1 .tex");
            // Construct synthetic 2-level BC1 (4096x2048 -> 2048x1024) with image_size 3840x2000.
            tex.header.texture_width = 4096;
            tex.header.texture_height = 2048;
            tex.header.image_width = 3840;
            tex.header.image_height = 2000;
            tex.images[0].mipmaps = vec![
                frame_pkg::TexMipmap {
                    width: 4096,
                    height: 2048,
                    condition_json: None,
                    was_lz4_compressed: false,
                    data: vec![0u8; (4096 / 4) * (2048 / 4) * 8],
                },
                frame_pkg::TexMipmap {
                    width: 2048,
                    height: 1024,
                    condition_json: None,
                    was_lz4_compressed: false,
                    data: vec![0u8; (2048 / 4) * (1024 / 4) * 8],
                },
            ];

            let skipped = GpuTexture::from_tex_file_capped(&gpu, &tex, "bc-4k-skip", Some(1536))
                .expect("upload 4K BC1 with cap=1536");
            assert_eq!(skipped.texture_size, (2048, 1024));
            assert_eq!(skipped.natural_size, (3840, 2000));
            assert!((skipped.uv_scale[0] - (3840.0 / 4096.0)).abs() < 1e-6);
            assert!((skipped.uv_scale[1] - (2000.0 / 2048.0)).abs() < 1e-6);

            // Spritesheet must NOT skip Mip 0.
            tex.spritesheet = Some(frame_pkg::TexSpritesheet {
                magic: "TEXS0002".to_string(),
                gif_width: None,
                gif_height: None,
                frames: Vec::new(),
            });
            let sheet_kept =
                GpuTexture::from_tex_file_capped(&gpu, &tex, "bc-4k-sheet", Some(1536))
                    .expect("upload 4K BC1 spritesheet");
            assert_eq!(sheet_kept.texture_size, (4096, 2048));
            assert_eq!(sheet_kept.natural_size, (3840, 2000));
            gpu.flush_uploads();
        }
    }

    #[test]
    fn uploads_rg88_r8_dxt1_dxt3_and_gracefully_degrades_embedded_mp4_tex() {
        let cfg = GpuContextConfig::default();
        let instance = GpuContext::create_instance(cfg);
        let gpu = GpuContext::new(instance, None, cfg).expect("headless GPU context");

        let r8 = TexFile::from_bytes(&build_synthetic_tex_v3(
            9,
            0,
            2,
            2,
            2,
            2,
            -1,
            false,
            &[10, 20, 30, 40],
        ))
        .unwrap();
        let uploaded_r8 = GpuTexture::from_tex_file(&gpu, &r8, "test-r8").unwrap();
        assert_eq!(uploaded_r8.format, wgpu::TextureFormat::R8Unorm);
        assert_eq!(uploaded_r8.we_format_id, 9);

        let rg88 = TexFile::from_bytes(&build_synthetic_tex_v3(
            8,
            0,
            2,
            2,
            2,
            2,
            -1,
            false,
            &[1, 2, 3, 4, 5, 6, 7, 8],
        ))
        .unwrap();
        let uploaded_rg88 = GpuTexture::from_tex_file(&gpu, &rg88, "test-rg88").unwrap();
        assert_eq!(uploaded_rg88.format, wgpu::TextureFormat::Rg8Unorm);
        assert_eq!(uploaded_rg88.we_format_id, 8);

        let dxt1 = TexFile::from_bytes(&build_synthetic_tex_v3(
            7,
            0,
            4,
            4,
            4,
            4,
            -1,
            false,
            &[0u8; 8],
        ))
        .unwrap();
        let uploaded_dxt1 = GpuTexture::from_tex_file(&gpu, &dxt1, "test-dxt1").unwrap();
        if gpu.supports_bc_compression() {
            assert_eq!(uploaded_dxt1.format, wgpu::TextureFormat::Bc1RgbaUnorm);
        }

        let dxt3 = TexFile::from_bytes(&build_synthetic_tex_v3(
            6,
            0,
            4,
            4,
            4,
            4,
            -1,
            false,
            &[0u8; 16],
        ))
        .unwrap();
        let uploaded_dxt3 = GpuTexture::from_tex_file(&gpu, &dxt3, "test-dxt3").unwrap();
        if gpu.supports_bc_compression() {
            assert_eq!(uploaded_dxt3.format, wgpu::TextureFormat::Bc2RgbaUnorm);
        }

        // Embedded MP4 video .tex must degrade gracefully to a transparent 1x1 placeholder
        // rather than failing static texture upload.
        let fake_mp4 = b"\x00\x00\x00\x18ftypmp42\x00\x00\x00\x00mp42isom";
        let mp4_tex = TexFile::from_bytes(&build_synthetic_tex_v3(
            0, 0, 1280, 720, 1280, 720, -1, false, fake_mp4,
        ))
        .unwrap();
        let degraded = GpuTexture::from_tex_file(&gpu, &mp4_tex, "test-mp4-degrade")
            .expect("embedded MP4 tex should gracefully degrade to placeholder");
        assert_eq!(degraded.texture_size, (1, 1));
        assert_eq!(degraded.natural_size, (1280, 720));
        gpu.flush_uploads();
    }
}
