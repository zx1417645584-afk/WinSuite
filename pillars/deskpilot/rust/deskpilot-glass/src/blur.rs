//! High-throughput BGRA/PBGRA image kernels:
//! - SSE2/AVX2 runtime-dispatched 3-pass separable box blur (approximates Gaussian)
//! - Bilinear downscale/upscale
//! - Sparse premultiplied-over compositing (`over_sparse`) for fast Dock icon layering

#[cfg(target_arch = "x86_64")]
use core::arch::x86_64::*;

/// Reusable scratch buffer to keep blur & refraction paths zero-allocation across frames.
#[derive(Default)]
pub struct BlurScratch {
    pub buf_a: Vec<u8>,
    pub buf_b: Vec<u8>,
    pub col_acc: Vec<u32>,
}

impl BlurScratch {
    pub fn ensure(&mut self, byte_len: usize, width: usize) {
        if self.buf_a.len() < byte_len {
            self.buf_a.resize(byte_len, 0);
        }
        if self.buf_b.len() < byte_len {
            self.buf_b.resize(byte_len, 0);
        }
        let acc_len = width.saturating_mul(4);
        if self.col_acc.len() < acc_len {
            self.col_acc.resize(acc_len, 0);
        }
    }
}

/// Bilinear resize of tightly packed BGRA8 buffers (`src_w * src_h * 4` -> `dst_w * dst_h * 4`).
pub fn resize_bgra(
    src: &[u8],
    src_w: usize,
    src_h: usize,
    dst: &mut [u8],
    dst_w: usize,
    dst_h: usize,
) -> bool {
    if src_w == 0
        || src_h == 0
        || dst_w == 0
        || dst_h == 0
        || src.len() < src_w * src_h * 4
        || dst.len() < dst_w * dst_h * 4
    {
        return false;
    }
    if src_w == dst_w && src_h == dst_h {
        let n = dst_w * dst_h * 4;
        dst[..n].copy_from_slice(&src[..n]);
        return true;
    }

    let scale_x = src_w as f32 / dst_w as f32;
    let scale_y = src_h as f32 / dst_h as f32;
    let max_x = (src_w - 1) as f32;
    let max_y = (src_h - 1) as f32;

    // Precompute X interpolation weights once per call
    let mut x_table: Vec<(usize, usize, u32, u32)> = Vec::with_capacity(dst_w);
    for dx in 0..dst_w {
        let fx = ((dx as f32 + 0.5) * scale_x - 0.5).clamp(0.0, max_x);
        let x0 = fx as usize;
        let x1 = (x0 + 1).min(src_w - 1);
        let tx = ((fx - x0 as f32) * 256.0 + 0.5) as u32;
        x_table.push((x0 * 4, x1 * 4, 256 - tx, tx));
    }

    for dy in 0..dst_h {
        let fy = ((dy as f32 + 0.5) * scale_y - 0.5).clamp(0.0, max_y);
        let y0 = fy as usize;
        let y1 = (y0 + 1).min(src_h - 1);
        let ty = ((fy - y0 as f32) * 256.0 + 0.5) as u32;
        let ity = 256 - ty;

        let row0 = &src[y0 * src_w * 4..(y0 + 1) * src_w * 4];
        let row1 = &src[y1 * src_w * 4..(y1 + 1) * src_w * 4];
        let out_row = &mut dst[dy * dst_w * 4..(dy + 1) * dst_w * 4];

        for (dx, &(o0, o1, itx, tx)) in x_table.iter().enumerate() {
            let d = dx * 4;
            for ch in 0..4 {
                let top = row0[o0 + ch] as u32 * itx + row0[o1 + ch] as u32 * tx;
                let bot = row1[o0 + ch] as u32 * itx + row1[o1 + ch] as u32 * tx;
                out_row[d + ch] = ((top * ity + bot * ty + 32768) >> 16) as u8;
            }
        }
    }
    true
}

/// 3-pass separable box blur approximating a Gaussian kernel (zero-alloc when given `scratch`).
pub fn blur_bgra_3pass_with_scratch(
    src: &[u8],
    dst: &mut [u8],
    width: usize,
    height: usize,
    radius: usize,
    scratch: &mut BlurScratch,
) -> bool {
    let bytes = width.saturating_mul(height).saturating_mul(4);
    if width == 0 || height == 0 || src.len() < bytes || dst.len() < bytes {
        return false;
    }
    if radius == 0 {
        dst[..bytes].copy_from_slice(&src[..bytes]);
        return true;
    }

    let r = radius.min(120);
    scratch.ensure(bytes, width);
    let buf_a = &mut scratch.buf_a[..bytes];
    let buf_b = &mut scratch.buf_b[..bytes];
    let col_acc = &mut scratch.col_acc[..width * 4];

    // Pass 1: src -> buf_a (H) -> buf_b (V)
    box_blur_h(src, buf_a, width, height, r);
    box_blur_v(buf_a, buf_b, width, height, r, col_acc);
    // Pass 2: buf_b -> buf_a (H) -> buf_b (V)
    box_blur_h(buf_b, buf_a, width, height, r);
    box_blur_v(buf_a, buf_b, width, height, r, col_acc);
    // Pass 3: buf_b -> buf_a (H) -> dst (V)
    box_blur_h(buf_b, buf_a, width, height, r);
    box_blur_v(buf_a, &mut dst[..bytes], width, height, r, col_acc);
    true
}

/// Convenience 3-pass blur allocating temporary scratch once.
pub fn blur_bgra_3pass(
    src: &[u8],
    dst: &mut [u8],
    width: usize,
    height: usize,
    radius: usize,
) -> bool {
    let mut scratch = BlurScratch::default();
    blur_bgra_3pass_with_scratch(src, dst, width, height, radius, &mut scratch)
}

#[inline]
fn box_blur_h(src: &[u8], dst: &mut [u8], w: usize, h: usize, r: usize) {
    let win = (2 * r + 1) as u32;
    let inv_q16 = ((1u64 << 16) + (win as u64 / 2)) / win as u64;
    let inv_u32 = inv_q16 as u32;
    let stride = w * 4;
    let w_last = w - 1;

    for y in 0..h {
        let srow = &src[y * stride..(y + 1) * stride];
        let drow = &mut dst[y * stride..(y + 1) * stride];

        let mut acc = [
            srow[0] as u32 * (r as u32 + 1),
            srow[1] as u32 * (r as u32 + 1),
            srow[2] as u32 * (r as u32 + 1),
            srow[3] as u32 * (r as u32 + 1),
        ];
        for k in 1..=r {
            let cx = k.min(w_last) * 4;
            acc[0] += srow[cx] as u32;
            acc[1] += srow[cx + 1] as u32;
            acc[2] += srow[cx + 2] as u32;
            acc[3] += srow[cx + 3] as u32;
        }

        let mid_start = (r + 1).min(w);
        let mid_end = w.saturating_sub(r + 1).max(mid_start);

        // Left border (clamped)
        for x in 0..mid_start {
            let d = x * 4;
            drow[d] = ((acc[0] * inv_u32 + 32768) >> 16).min(255) as u8;
            drow[d + 1] = ((acc[1] * inv_u32 + 32768) >> 16).min(255) as u8;
            drow[d + 2] = ((acc[2] * inv_u32 + 32768) >> 16).min(255) as u8;
            drow[d + 3] = ((acc[3] * inv_u32 + 32768) >> 16).min(255) as u8;
            let add_x = (x + r + 1).min(w_last) * 4;
            let rem_x = x.saturating_sub(r) * 4;
            acc[0] = acc[0] + srow[add_x] as u32 - srow[rem_x] as u32;
            acc[1] = acc[1] + srow[add_x + 1] as u32 - srow[rem_x + 1] as u32;
            acc[2] = acc[2] + srow[add_x + 2] as u32 - srow[rem_x + 2] as u32;
            acc[3] = acc[3] + srow[add_x + 3] as u32 - srow[rem_x + 3] as u32;
        }

        // Branchless interior
        for x in mid_start..mid_end {
            let d = x * 4;
            drow[d] = ((acc[0] * inv_u32 + 32768) >> 16).min(255) as u8;
            drow[d + 1] = ((acc[1] * inv_u32 + 32768) >> 16).min(255) as u8;
            drow[d + 2] = ((acc[2] * inv_u32 + 32768) >> 16).min(255) as u8;
            drow[d + 3] = ((acc[3] * inv_u32 + 32768) >> 16).min(255) as u8;
            let add_x = (x + r + 1) * 4;
            let rem_x = (x - r) * 4;
            acc[0] = acc[0] + srow[add_x] as u32 - srow[rem_x] as u32;
            acc[1] = acc[1] + srow[add_x + 1] as u32 - srow[rem_x + 1] as u32;
            acc[2] = acc[2] + srow[add_x + 2] as u32 - srow[rem_x + 2] as u32;
            acc[3] = acc[3] + srow[add_x + 3] as u32 - srow[rem_x + 3] as u32;
        }

        // Right border (clamped)
        for x in mid_end..w {
            let d = x * 4;
            drow[d] = ((acc[0] * inv_u32 + 32768) >> 16).min(255) as u8;
            drow[d + 1] = ((acc[1] * inv_u32 + 32768) >> 16).min(255) as u8;
            drow[d + 2] = ((acc[2] * inv_u32 + 32768) >> 16).min(255) as u8;
            drow[d + 3] = ((acc[3] * inv_u32 + 32768) >> 16).min(255) as u8;
            let add_x = (x + r + 1).min(w_last) * 4;
            let rem_x = x.saturating_sub(r) * 4;
            acc[0] = acc[0] + srow[add_x] as u32 - srow[rem_x] as u32;
            acc[1] = acc[1] + srow[add_x + 1] as u32 - srow[rem_x + 1] as u32;
            acc[2] = acc[2] + srow[add_x + 2] as u32 - srow[rem_x + 2] as u32;
            acc[3] = acc[3] + srow[add_x + 3] as u32 - srow[rem_x + 3] as u32;
        }
    }
}

/// Cache-friendly row-major vertical box blur with SSE2/AVX2 inner vectorization.
#[inline]
fn box_blur_v(src: &[u8], dst: &mut [u8], w: usize, h: usize, r: usize, col_acc: &mut [u32]) {
    let stride = w * 4;
    let h_last = h - 1;
    let win = (2 * r + 1) as u32;
    let inv_u32 = (((1u64 << 16) + (win as u64 / 2)) / win as u64) as u32;

    // Seed column accumulators with (r + 1) * row[0] + sum(row[1..=r])
    let r_plus_1 = (r + 1) as u32;
    let row0 = &src[0..stride];
    for i in 0..stride {
        col_acc[i] = row0[i] as u32 * r_plus_1;
    }
    for k in 1..=r {
        let rk = &src[k.min(h_last) * stride..(k.min(h_last) + 1) * stride];
        for i in 0..stride {
            col_acc[i] += rk[i] as u32;
        }
    }

    #[cfg(target_arch = "x86_64")]
    let use_avx2 = std::is_x86_feature_detected!("avx2");

    for y in 0..h {
        let drow = &mut dst[y * stride..(y + 1) * stride];
        let add_y = (y + r + 1).min(h_last);
        let rem_y = y.saturating_sub(r);
        let add_row = &src[add_y * stride..(add_y + 1) * stride];
        let rem_row = &src[rem_y * stride..(rem_y + 1) * stride];

        #[cfg(target_arch = "x86_64")]
        if use_avx2 && stride >= 32 {
            // SAFETY: AVX2 checked at runtime; slice lengths are all >= stride.
            unsafe {
                box_blur_v_row_avx2(col_acc, add_row, rem_row, drow, inv_u32);
            }
            continue;
        }

        #[cfg(target_arch = "x86_64")]
        if stride >= 16 {
            // SAFETY: SSE2 is baseline on x86_64; slice lengths are all >= stride.
            unsafe {
                box_blur_v_row_sse2(col_acc, add_row, rem_row, drow, inv_u32);
            }
            continue;
        }

        for i in 0..stride {
            drow[i] = ((col_acc[i] * inv_u32 + 32768) >> 16).min(255) as u8;
            col_acc[i] = col_acc[i] + add_row[i] as u32 - rem_row[i] as u32;
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse2")]
unsafe fn box_blur_v_row_sse2(
    acc: &mut [u32],
    add_row: &[u8],
    rem_row: &[u8],
    drow: &mut [u8],
    inv_u32: u32,
) {
    let n = drow.len();
    unsafe {
        let v_zero = _mm_setzero_si128();
        let mut i = 0usize;
        while i + 8 <= n {
            let a0 = _mm_loadu_si128(acc.as_ptr().add(i) as *const __m128i);
            let a1 = _mm_loadu_si128(acc.as_ptr().add(i + 4) as *const __m128i);
            for k in 0..8 {
                let v = *acc.get_unchecked(i + k);
                *drow.get_unchecked_mut(i + k) = ((v * inv_u32 + 32768) >> 16).min(255) as u8;
            }
            let add_bytes = _mm_loadl_epi64(add_row.as_ptr().add(i) as *const __m128i);
            let rem_bytes = _mm_loadl_epi64(rem_row.as_ptr().add(i) as *const __m128i);
            let add16 = _mm_unpacklo_epi8(add_bytes, v_zero);
            let rem16 = _mm_unpacklo_epi8(rem_bytes, v_zero);
            let add_lo = _mm_unpacklo_epi16(add16, v_zero);
            let add_hi = _mm_unpackhi_epi16(add16, v_zero);
            let rem_lo = _mm_unpacklo_epi16(rem16, v_zero);
            let rem_hi = _mm_unpackhi_epi16(rem16, v_zero);
            let n0 = _mm_sub_epi32(_mm_add_epi32(a0, add_lo), rem_lo);
            let n1 = _mm_sub_epi32(_mm_add_epi32(a1, add_hi), rem_hi);
            _mm_storeu_si128(acc.as_mut_ptr().add(i) as *mut __m128i, n0);
            _mm_storeu_si128(acc.as_mut_ptr().add(i + 4) as *mut __m128i, n1);
            i += 8;
        }
        while i < n {
            *drow.get_unchecked_mut(i) = ((*acc.get_unchecked(i) * inv_u32 + 32768) >> 16).min(255) as u8;
            *acc.get_unchecked_mut(i) = *acc.get_unchecked(i) + *add_row.get_unchecked(i) as u32
                - *rem_row.get_unchecked(i) as u32;
            i += 1;
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn box_blur_v_row_avx2(
    acc: &mut [u32],
    add_row: &[u8],
    rem_row: &[u8],
    drow: &mut [u8],
    inv_u32: u32,
) {
    let n = drow.len();
    unsafe {
        let v_inv = _mm256_set1_epi32(inv_u32 as i32);
        let v_half = _mm256_set1_epi32(32768);
        let mut i = 0usize;
        while i + 8 <= n {
            let a = _mm256_loadu_si256(acc.as_ptr().add(i) as *const __m256i);
            let prod = _mm256_add_epi32(_mm256_mullo_epi32(a, v_inv), v_half);
            let shifted = _mm256_srli_epi32(prod, 16);
            let mut tmp = [0u32; 8];
            _mm256_storeu_si256(tmp.as_mut_ptr() as *mut __m256i, shifted);
            for k in 0..8 {
                *drow.get_unchecked_mut(i + k) = tmp[k].min(255) as u8;
            }
            let add_b = _mm_loadl_epi64(add_row.as_ptr().add(i) as *const __m128i);
            let rem_b = _mm_loadl_epi64(rem_row.as_ptr().add(i) as *const __m128i);
            let add32 = _mm256_cvtepu8_epi32(add_b);
            let rem32 = _mm256_cvtepu8_epi32(rem_b);
            let next = _mm256_sub_epi32(_mm256_add_epi32(a, add32), rem32);
            _mm256_storeu_si256(acc.as_mut_ptr().add(i) as *mut __m256i, next);
            i += 8;
        }
        while i < n {
            *drow.get_unchecked_mut(i) = ((*acc.get_unchecked(i) * inv_u32 + 32768) >> 16).min(255) as u8;
            *acc.get_unchecked_mut(i) = *acc.get_unchecked(i) + *add_row.get_unchecked(i) as u32
                - *rem_row.get_unchecked(i) as u32;
            i += 1;
        }
    }
}

/// Fast sparse premultiplied-BGRA over compositing (`src` over `dst`, identical dimensions).
/// Skips transparent runs (64-bit zero check) — ideal for icon layers over cached Dock glass.
pub fn over_sparse(dst: &mut [u8], src: &[u8]) {
    let n = dst.len().min(src.len()) & !3;
    let mut i = 0usize;
    while i + 8 <= n {
        let mut chunk = [0u8; 8];
        chunk.copy_from_slice(&src[i..i + 8]);
        let s64 = u64::from_ne_bytes(chunk);
        if s64 == 0 {
            i += 8;
            continue;
        }
        for o in [i, i + 4] {
            let sa = src[o + 3] as u32;
            if sa == 0 {
                continue;
            }
            if sa == 255 {
                dst[o..o + 4].copy_from_slice(&src[o..o + 4]);
            } else {
                let inv = 255 - sa;
                dst[o] = (src[o] as u32 + ((dst[o] as u32 * inv + 127) / 255)).min(255) as u8;
                dst[o + 1] =
                    (src[o + 1] as u32 + ((dst[o + 1] as u32 * inv + 127) / 255)).min(255) as u8;
                dst[o + 2] =
                    (src[o + 2] as u32 + ((dst[o + 2] as u32 * inv + 127) / 255)).min(255) as u8;
                dst[o + 3] = (sa + ((dst[o + 3] as u32 * inv + 127) / 255)).min(255) as u8;
            }
        }
        i += 8;
    }
    while i < n {
        let sa = src[i + 3] as u32;
        if sa == 255 {
            dst[i..i + 4].copy_from_slice(&src[i..i + 4]);
        } else if sa > 0 {
            let inv = 255 - sa;
            dst[i] = (src[i] as u32 + ((dst[i] as u32 * inv + 127) / 255)).min(255) as u8;
            dst[i + 1] =
                (src[i + 1] as u32 + ((dst[i + 1] as u32 * inv + 127) / 255)).min(255) as u8;
            dst[i + 2] =
                (src[i + 2] as u32 + ((dst[i + 2] as u32 * inv + 127) / 255)).min(255) as u8;
            dst[i + 3] = (sa + ((dst[i + 3] as u32 * inv + 127) / 255)).min(255) as u8;
        }
        i += 4;
    }
}
