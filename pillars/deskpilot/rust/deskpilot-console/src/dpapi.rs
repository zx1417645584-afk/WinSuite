//! Win32 DPAPI secret protection (`CurrentUser`, null entropy) compatible with DeskPilot C#
//! `ProtectedData.Protect(..., null, DataProtectionScope.CurrentUser)` and
//! `deskpilot-host/src/translate_ocr.rs::unprotect_api_key`.
//!
//! Encrypted strings use the exact wire/config format `"dpapi:<standard-base64>"`.

use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use windows::core::PCWSTR;

/// Prefix marking a DPAPI-encrypted secret in `config.json`.
pub const DPAPI_PREFIX: &str = "dpapi:";

const BASE64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Deterministic RAII guard for Win32 `LocalAlloc` buffers returned by `CryptProtectData` /
/// `CryptUnprotectData`. Optionally zeroizes plaintext memory prior to calling `LocalFree`.
struct LocalMemGuard {
    ptr: *mut u8,
    len: usize,
    zeroize: bool,
}

impl LocalMemGuard {
    fn new(ptr: *mut u8, len: usize, zeroize: bool) -> Self {
        Self { ptr, len, zeroize }
    }
}

impl Drop for LocalMemGuard {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe {
                if self.zeroize && self.len > 0 {
                    std::ptr::write_bytes(self.ptr, 0, self.len);
                }
                let _ = LocalFree(Some(HLOCAL(self.ptr.cast())));
            }
        }
    }
}

/// Encodes `bytes` using standard RFC 4648 Base64 (`A-Za-z0-9+/`) with `=` padding.
pub fn base64_encode(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    let mut chunks = bytes.chunks_exact(3);
    for chunk in &mut chunks {
        let n = ((chunk[0] as u32) << 16) | ((chunk[1] as u32) << 8) | (chunk[2] as u32);
        out.push(BASE64_TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(BASE64_TABLE[((n >> 12) & 0x3F) as usize] as char);
        out.push(BASE64_TABLE[((n >> 6) & 0x3F) as usize] as char);
        out.push(BASE64_TABLE[(n & 0x3F) as usize] as char);
    }
    let rem = chunks.remainder();
    match rem.len() {
        1 => {
            let n = (rem[0] as u32) << 16;
            out.push(BASE64_TABLE[((n >> 18) & 0x3F) as usize] as char);
            out.push(BASE64_TABLE[((n >> 12) & 0x3F) as usize] as char);
            out.push('=');
            out.push('=');
        }
        2 => {
            let n = ((rem[0] as u32) << 16) | ((rem[1] as u32) << 8);
            out.push(BASE64_TABLE[((n >> 18) & 0x3F) as usize] as char);
            out.push(BASE64_TABLE[((n >> 12) & 0x3F) as usize] as char);
            out.push(BASE64_TABLE[((n >> 6) & 0x3F) as usize] as char);
            out.push('=');
        }
        _ => {}
    }
    out
}

#[inline]
fn decode_base64_char(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// Decodes standard RFC 4648 Base64 (`A-Za-z0-9+/`, `=` padding), ignoring ASCII whitespace
/// and rejecting invalid characters, misaligned lengths, or malformed padding.
pub fn base64_decode(input: &str) -> Result<Vec<u8>, String> {
    let cleaned: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if cleaned.is_empty() {
        return Ok(Vec::new());
    }
    if !cleaned.len().is_multiple_of(4) {
        return Err("invalid base64 length".to_string());
    }

    let mut out = Vec::with_capacity((cleaned.len() / 4) * 3);
    let total_groups = cleaned.len() / 4;
    for (group_idx, chunk) in cleaned.chunks_exact(4).enumerate() {
        let is_last = group_idx + 1 == total_groups;
        let (b0, b1, b2, b3) = (chunk[0], chunk[1], chunk[2], chunk[3]);

        let v0 = decode_base64_char(b0)
            .ok_or_else(|| format!("invalid base64 character at offset {}", group_idx * 4))?;
        let v1 = decode_base64_char(b1)
            .ok_or_else(|| format!("invalid base64 character at offset {}", group_idx * 4 + 1))?;

        match (b2, b3) {
            (b'=', b'=') => {
                if !is_last {
                    return Err("unexpected base64 padding before end of input".to_string());
                }
                if (v1 & 0x0F) != 0 {
                    return Err("non-canonical trailing bits in base64 padding".to_string());
                }
                out.push((v0 << 2) | (v1 >> 4));
            }
            (b'=', _) => {
                return Err("malformed base64 padding".to_string());
            }
            (_, b'=') => {
                if !is_last {
                    return Err("unexpected base64 padding before end of input".to_string());
                }
                let v2 = decode_base64_char(b2).ok_or_else(|| {
                    format!("invalid base64 character at offset {}", group_idx * 4 + 2)
                })?;
                if (v2 & 0x03) != 0 {
                    return Err("non-canonical trailing bits in base64 padding".to_string());
                }
                out.push((v0 << 2) | (v1 >> 4));
                out.push((v1 << 4) | (v2 >> 2));
            }
            _ => {
                let v2 = decode_base64_char(b2).ok_or_else(|| {
                    format!("invalid base64 character at offset {}", group_idx * 4 + 2)
                })?;
                let v3 = decode_base64_char(b3).ok_or_else(|| {
                    format!("invalid base64 character at offset {}", group_idx * 4 + 3)
                })?;
                out.push((v0 << 2) | (v1 >> 4));
                out.push((v1 << 4) | (v2 >> 2));
                out.push((v2 << 6) | v3);
            }
        }
    }

    Ok(out)
}

/// Encrypts a plaintext secret for the current Windows user (`DPAPI`, null entropy) and returns
/// `"dpapi:<base64>"`. Empty inputs return `Ok("")`, and already-protected `"dpapi:..."` values
/// are returned unchanged (idempotent).
pub fn protect_secret(plain: &str) -> Result<String, String> {
    let trimmed = plain.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.starts_with(DPAPI_PREFIX) {
        return Ok(trimmed.to_string());
    }

    let bytes = trimmed.as_bytes();
    let cb_data = u32::try_from(bytes.len()).map_err(|_| "secret exceeds u32 length".to_string())?;
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: cb_data,
        pbData: bytes.as_ptr().cast_mut(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();

    unsafe {
        CryptProtectData(
            &in_blob,
            PCWSTR::null(),
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
        .map_err(|err| format!("CryptProtectData failed: {err}"))?;
    }

    let _guard = LocalMemGuard::new(out_blob.pbData, out_blob.cbData as usize, false);
    if out_blob.pbData.is_null() || out_blob.cbData == 0 {
        return Err("CryptProtectData returned empty buffer".to_string());
    }
    let cipher_bytes = unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) };
    Ok(format!("{DPAPI_PREFIX}{}", base64_encode(cipher_bytes)))
}

/// Decrypts a `"dpapi:<base64>"` secret for the current Windows user (`DPAPI`, null entropy).
/// Empty inputs return `Ok("")`; legacy plaintext strings without `"dpapi:"` pass through unchanged.
pub fn unprotect_secret(stored: &str) -> Result<String, String> {
    let trimmed = stored.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    let Some(b64) = trimmed.strip_prefix(DPAPI_PREFIX) else {
        return Ok(trimmed.to_string());
    };

    let cipher = base64_decode(b64)?;
    if cipher.is_empty() {
        return Err("empty dpapi payload".to_string());
    }
    let cb_data = u32::try_from(cipher.len()).map_err(|_| "cipher exceeds u32 length".to_string())?;
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: cb_data,
        pbData: cipher.as_ptr().cast_mut(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();

    unsafe {
        CryptUnprotectData(
            &in_blob,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
        .map_err(|err| format!("CryptUnprotectData failed: {err}"))?;
    }

    let _guard = LocalMemGuard::new(out_blob.pbData, out_blob.cbData as usize, true);
    if out_blob.pbData.is_null() || out_blob.cbData == 0 {
        return Ok(String::new());
    }
    let plain_bytes = unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) };
    String::from_utf8(plain_bytes.to_vec()).map_err(|err| format!("decrypted secret is not UTF-8: {err}"))
}

/// Encrypts a plaintext secret for the current Windows user (`DPAPI`) with optional entropy and
/// returns raw RFC 4648 Base64 (NO `"dpapi:"` prefix), matching C#
/// `ProtectedData.Protect(Encoding.UTF8.GetBytes(plain), entropy, DataProtectionScope.CurrentUser)`.
/// Empty inputs return `Ok("")`.
pub fn protect_secret_raw_with_entropy(plain: &str, entropy: &[u8]) -> Result<String, String> {
    if plain.is_empty() {
        return Ok(String::new());
    }

    let bytes = plain.as_bytes();
    let cb_data = u32::try_from(bytes.len()).map_err(|_| "secret exceeds u32 length".to_string())?;
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: cb_data,
        pbData: bytes.as_ptr().cast_mut(),
    };

    let entropy_blob = if entropy.is_empty() {
        None
    } else {
        let cb_entropy =
            u32::try_from(entropy.len()).map_err(|_| "entropy exceeds u32 length".to_string())?;
        Some(CRYPT_INTEGER_BLOB {
            cbData: cb_entropy,
            pbData: entropy.as_ptr().cast_mut(),
        })
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();

    unsafe {
        CryptProtectData(
            &in_blob,
            PCWSTR::null(),
            entropy_blob.as_ref().map(|b| b as *const CRYPT_INTEGER_BLOB),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
        .map_err(|err| format!("CryptProtectData failed: {err}"))?;
    }

    let _guard = LocalMemGuard::new(out_blob.pbData, out_blob.cbData as usize, false);
    if out_blob.pbData.is_null() || out_blob.cbData == 0 {
        return Err("CryptProtectData returned empty buffer".to_string());
    }
    let cipher_bytes = unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) };
    Ok(base64_encode(cipher_bytes))
}

/// Decrypts a raw RFC 4648 Base64 DPAPI blob for the current Windows user with optional entropy,
/// matching C# `ProtectedData.Unprotect(enc, entropy, DataProtectionScope.CurrentUser)`.
/// Empty/whitespace inputs return `Ok("")`.
pub fn unprotect_secret_raw_with_entropy(
    stored_b64: &str,
    entropy: &[u8],
) -> Result<String, String> {
    let trimmed = stored_b64.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }

    let cipher = base64_decode(trimmed)?;
    if cipher.is_empty() {
        return Err("empty dpapi payload".to_string());
    }
    let cb_data = u32::try_from(cipher.len()).map_err(|_| "cipher exceeds u32 length".to_string())?;
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: cb_data,
        pbData: cipher.as_ptr().cast_mut(),
    };

    let entropy_blob = if entropy.is_empty() {
        None
    } else {
        let cb_entropy =
            u32::try_from(entropy.len()).map_err(|_| "entropy exceeds u32 length".to_string())?;
        Some(CRYPT_INTEGER_BLOB {
            cbData: cb_entropy,
            pbData: entropy.as_ptr().cast_mut(),
        })
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();

    unsafe {
        CryptUnprotectData(
            &in_blob,
            None,
            entropy_blob.as_ref().map(|b| b as *const CRYPT_INTEGER_BLOB),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
        .map_err(|err| format!("CryptUnprotectData failed: {err}"))?;
    }

    let _guard = LocalMemGuard::new(out_blob.pbData, out_blob.cbData as usize, true);
    if out_blob.pbData.is_null() || out_blob.cbData == 0 {
        return Ok(String::new());
    }
    let plain_bytes = unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) };
    String::from_utf8(plain_bytes.to_vec())
        .map_err(|err| format!("decrypted secret is not UTF-8: {err}"))
}

/// Produces a safe masked UI preview of either a plaintext secret or a stored `"dpapi:..."` token.
/// Never leaks the full key or raw ciphertext.
pub fn mask_secret_preview(plain_or_stored: &str) -> String {
    let trimmed = plain_or_stored.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    let resolved = if trimmed.starts_with(DPAPI_PREFIX) {
        match unprotect_secret(trimmed) {
            Ok(plain) if !plain.is_empty() => plain,
            _ => return "••••••••".to_string(),
        }
    } else {
        trimmed.to_string()
    };

    let chars: Vec<char> = resolved.chars().collect();
    if chars.len() <= 8 {
        return "••••••••".to_string();
    }

    let head: String = chars[..3].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}••••••{tail}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_rfc4648_vectors_encode_and_decode() {
        let vectors: &[(&[u8], &str)] = &[
            (b"", ""),
            (b"f", "Zg=="),
            (b"fo", "Zm8="),
            (b"foo", "Zm9v"),
            (b"foob", "Zm9vYg=="),
            (b"fooba", "Zm9vYmE="),
            (b"foobar", "Zm9vYmFy"),
            (&[0x00, 0x10, 0x83, 0x10, 0x51, 0x87, 0x20, 0x92, 0x8B], "ABCDEFGHIJKL"),
            (&[0xFF, 0xFE, 0x00, 0x01, 0x7F, 0x80], "//4AAX+A"),
        ];

        for &(raw, expected_b64) in vectors {
            assert_eq!(base64_encode(raw), expected_b64);
            let decoded = base64_decode(expected_b64).expect("valid RFC4648 vector");
            assert_eq!(decoded.as_slice(), raw);
        }

        // Ignore ASCII whitespace during decode
        let spaced = " Zm9v \r\n YmFy \t ";
        assert_eq!(base64_decode(spaced).expect("whitespace ignored"), b"foobar");
    }

    #[test]
    fn base64_decode_rejects_invalid_inputs() {
        assert!(base64_decode("abc").is_err(), "misaligned length");
        assert!(base64_decode("Zm9!").is_err(), "invalid character");
        assert!(base64_decode("====").is_err(), "padding in first two chars");
        assert!(base64_decode("Z=9v").is_err(), "malformed padding");
        assert!(base64_decode("Zg==Zg==").is_err(), "padding before end");
        assert!(base64_decode("Zh==").is_err(), "non-canonical trailing bits");
    }

    #[test]
    fn dpapi_roundtrip_ascii_unicode_and_long_api_key() {
        let samples = [
            "sk-1234567890abcdef",
            "sk-deepseek-密钥测试-こんにちは-🚀-9876543210",
            "sk-proj-abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ_-0123456789abcdef",
        ];

        for plain in samples {
            let protected = protect_secret(plain).expect("protect_secret succeeds");
            assert!(
                protected.starts_with(DPAPI_PREFIX),
                "expected dpapi prefix, got {protected}"
            );
            assert_ne!(protected, plain);
            assert!(
                !protected.contains(plain),
                "protected token must not contain plaintext"
            );

            let unprotected = unprotect_secret(&protected).expect("unprotect_secret succeeds");
            assert_eq!(unprotected, plain);
        }
    }

    #[test]
    fn protect_secret_is_idempotent_on_existing_dpapi_token() {
        let protected = protect_secret("sk-idempotent-test-key-42").expect("protect");
        let re_protected = protect_secret(&protected).expect("idempotent protect");
        assert_eq!(re_protected, protected);

        let with_spaces = format!("  {protected}  ");
        let re_protected_trimmed = protect_secret(&with_spaces).expect("trimmed idempotent");
        assert_eq!(re_protected_trimmed, protected);
    }

    #[test]
    fn unprotect_secret_passes_through_legacy_plaintext() {
        assert_eq!(unprotect_secret("sk-plain").expect("legacy plaintext"), "sk-plain");
        assert_eq!(
            unprotect_secret("  sk-legacy-123  ").expect("trimmed legacy"),
            "sk-legacy-123"
        );
    }

    #[test]
    fn empty_input_and_invalid_dpapi_errors_handled_cleanly() {
        assert_eq!(protect_secret("").expect("empty protect"), "");
        assert_eq!(protect_secret("   \t\n  ").expect("blank protect"), "");
        assert_eq!(unprotect_secret("").expect("empty unprotect"), "");
        assert_eq!(unprotect_secret("   ").expect("blank unprotect"), "");

        assert!(unprotect_secret("dpapi:").is_err(), "empty dpapi payload");
        assert!(
            unprotect_secret("dpapi:NOT_VALID_BASE64!!!").is_err(),
            "invalid base64"
        );
        assert!(
            unprotect_secret("dpapi:Zm9vYmFy").is_err(),
            "valid base64 but invalid dpapi blob"
        );
    }

    #[test]
    fn mask_secret_preview_hides_full_keys_for_plain_and_dpapi() {
        assert_eq!(mask_secret_preview(""), "");
        assert_eq!(mask_secret_preview("   "), "");
        assert_eq!(mask_secret_preview("short"), "••••••••");
        assert_eq!(mask_secret_preview("12345678"), "••••••••");
        assert_eq!(mask_secret_preview("sk-1234567890abcd"), "sk-••••••abcd");

        let protected = protect_secret("sk-9876543210wxyz").expect("protect");
        assert_eq!(mask_secret_preview(&protected), "sk-••••••wxyz");
        assert_eq!(mask_secret_preview("dpapi:invalid!!!"), "••••••••");
    }

    #[test]
    fn raw_dpapi_with_workshop_entropy_roundtrip_and_mismatch() {
        let entropy = b"DeskPilot.Workshop.SteamAuth.v1";
        let wrong_entropy = b"DeskPilot.Workshop.SteamAuth.v2";

        // Empty inputs
        assert_eq!(
            protect_secret_raw_with_entropy("", entropy).expect("empty protect"),
            ""
        );
        assert_eq!(
            unprotect_secret_raw_with_entropy("", entropy).expect("empty unprotect"),
            ""
        );
        assert_eq!(
            unprotect_secret_raw_with_entropy("  \r\n\t ", entropy).expect("whitespace unprotect"),
            ""
        );

        // Round-trip ASCII, spaces, unicode
        let samples = [
            "P@ssw0rd!Steam#2026",
            " leading and trailing spaces ",
            "密码测试-SteamGuard-🔐",
        ];
        for plain in samples {
            let b64 = protect_secret_raw_with_entropy(plain, entropy).expect("protect raw");
            assert!(
                !b64.starts_with(DPAPI_PREFIX),
                "raw output must not have dpapi: prefix"
            );
            assert!(!b64.is_empty());
            assert_ne!(b64, plain);

            let recovered =
                unprotect_secret_raw_with_entropy(&b64, entropy).expect("unprotect raw");
            assert_eq!(recovered, plain);

            // Wrong entropy or null entropy must fail decryption
            assert!(
                unprotect_secret_raw_with_entropy(&b64, wrong_entropy).is_err(),
                "wrong entropy must fail"
            );
            assert!(
                unprotect_secret_raw_with_entropy(&b64, &[]).is_err(),
                "missing entropy must fail"
            );
        }
    }
}
