use std::collections::{BTreeMap, HashSet};

use super::ReflectedUniform;
use super::glsl_rewrite::is_ident_byte;

/// Rewrites common HLSL/GLSL-120 idioms used in community Workshop shaders into strict GLSL 450:
/// 1. Parenthesized boolean comparisons multiplied/added with scalars: `(a < b) * 6.0` -> `float(a < b) * 6.0`.
/// 2. Implicit `vec4 -> float` truncation on texture sample initializers:
///    `float mask = texture(...);` -> `float mask = texture(...).r;`.
/// 3. Implicit `vec4 -> vec3` overloads for user-defined single-argument `vec3 fn(vec3 x)` helpers
///    (e.g. `HillACES(texSample2D(...) * str)`), emitting `vec3 fn(vec4 v) { return fn(v.rgb); }`.
pub(super) fn rewrite_hlsl_compat(src: &str, combos: &BTreeMap<String, i64>) -> String {
    let mut vec3_helpers: Vec<String> = Vec::new();
    let mut existing_vec4_helpers: HashSet<String> = HashSet::new();
    let mut bool_vars: HashSet<String> = HashSet::new();
    let mut int_vars: HashSet<String> = HashSet::new();
    let mut uint_vars: HashSet<String> = HashSet::new();
    let mut out = String::with_capacity(src.len() + 256);

    for raw_line in src.lines() {
        let (code, comment) = match raw_line.find("//") {
            Some(idx) => (&raw_line[..idx], &raw_line[idx..]),
            None => (raw_line, ""),
        };

        // Track local `bool`, `int`, and `uint` variable names for HLSL implicit bool-multiply casts.
        collect_local_scalar_decls(code, &mut bool_vars, &mut int_vars, &mut uint_vars);

        // Detect `vec3 <fn>(vec3 <param>)` and existing `vec3 <fn>(vec4 <param>)` definitions.
        let trimmed = code.trim();
        if let Some(after_ret) = trimmed.strip_prefix("vec3 ")
            && let Some(lparen) = after_ret.find('(')
            && let Some(rparen) = after_ret[lparen + 1..].find(')')
        {
            let fn_name = after_ret[..lparen].trim();
            let params = after_ret[lparen + 1..lparen + 1 + rparen].trim();
            if !fn_name.is_empty()
                && fn_name.bytes().all(is_ident_byte)
                && !params.contains(',')
                && (after_ret[lparen + 1 + rparen + 1..].contains('{') || !trimmed.ends_with(';'))
            {
                let first_ty = params
                    .split_whitespace()
                    .find(|tok| !matches!(*tok, "in" | "const" | "highp" | "mediump" | "lowp"));
                if first_ty == Some("vec3") && !vec3_helpers.iter().any(|h| h == fn_name) {
                    vec3_helpers.push(fn_name.to_string());
                } else if first_ty == Some("vec4") {
                    existing_vec4_helpers.insert(fn_name.to_string());
                }
            }
        }

        // Before `void main()`, inject `vec3 <fn>(vec4 v)` wrappers and HLSL `rotateVec2(vec4, float)` narrowing.
        if trimmed.starts_with("void main") {
            for fn_name in vec3_helpers.drain(..) {
                if !existing_vec4_helpers.contains(&fn_name) {
                    out.push_str(&format!(
                        "vec3 {fn_name}(vec4 _we_v4) {{ return {fn_name}(_we_v4.rgb); }}\n"
                    ));
                }
            }
            if src.contains("rotateVec2(") && !src.contains("rotateVec2(vec4") {
                out.push_str("vec2 rotateVec2(vec4 _we_v4, float _we_r) { return rotateVec2(_we_v4.xy, _we_r); }\n");
            }
        }

        let mut line = rewrite_bool_arith_in_line(code);
        line = rewrite_static_const_in_line(&line);
        line = rewrite_bool_var_mul_assign_in_line(&line, &bool_vars, &int_vars, &uint_vars);
        line = rewrite_vec3_mul_vec4_uniform_in_line(&line);
        line = rewrite_combo_ternary_in_line(&line, combos);
        line = rewrite_float_texture_init(&line);
        line = rewrite_int_float_builtin_init(&line);
        line = rewrite_int_for_loop_float_bounds(&line);
        line = rewrite_uint_modulo_in_line(&line);
        out.push_str(&line);
        out.push_str(comment);
        out.push('\n');
    }

    out
}

/// Collects local `bool`, `int`, and `uint` variable names declared on a line
/// (supporting comma-separated and semicolon-separated declarations like `int a = 0, b = 1;`).
fn collect_local_scalar_decls(
    code: &str,
    bool_vars: &mut HashSet<String>,
    int_vars: &mut HashSet<String>,
    uint_vars: &mut HashSet<String>,
) {
    for stmt in code.split(';') {
        let s = stmt.trim();
        let (target_set, rest) = if let Some(r) = s.strip_prefix("bool ") {
            (&mut *bool_vars, r)
        } else if let Some(r) = s.strip_prefix("int ") {
            (&mut *int_vars, r)
        } else if let Some(r) = s.strip_prefix("uint ") {
            (&mut *uint_vars, r)
        } else {
            continue;
        };
        if rest.contains('(') && !rest.contains('=') {
            // Skip function declarations/definitions like `bool foo(...)`.
            continue;
        }
        // Split top-level comma-separated declarators (depth 0).
        let mut depth = 0usize;
        let mut start = 0usize;
        let bytes = rest.as_bytes();
        for (idx, &b) in bytes.iter().enumerate() {
            match b {
                b'(' | b'[' => depth += 1,
                b')' | b']' => depth = depth.saturating_sub(1),
                b',' if depth == 0 => {
                    if let Some(name) = extract_decl_ident(&rest[start..idx]) {
                        target_set.insert(name);
                    }
                    start = idx + 1;
                }
                _ => {}
            }
        }
        if let Some(name) = extract_decl_ident(&rest[start..]) {
            target_set.insert(name);
        }
    }
}

fn extract_decl_ident(part: &str) -> Option<String> {
    let lhs = part.split('=').next()?.trim();
    let ident = lhs
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .next()?;
    if !ident.is_empty()
        && (ident.as_bytes()[0].is_ascii_alphabetic() || ident.as_bytes()[0] == b'_')
    {
        Some(ident.to_string())
    } else {
        None
    }
}

/// Rewrites HLSL implicit boolean multiplication assignments like `barLeft *= isLeftChannel;`
/// into strict GLSL 450 `barLeft *= int(isLeftChannel);` (or `uint(...)` / `float(...)`).
fn rewrite_bool_var_mul_assign_in_line(
    code: &str,
    bool_vars: &HashSet<String>,
    int_vars: &HashSet<String>,
    uint_vars: &HashSet<String>,
) -> String {
    if bool_vars.is_empty() || !code.contains("*=") {
        return code.to_string();
    }
    let mut parts: Vec<String> = Vec::new();
    for raw_stmt in code.split(';') {
        if let Some((lhs_raw, rhs_raw)) = raw_stmt.split_once("*=") {
            let rhs_trim = rhs_raw.trim();
            if bool_vars.contains(rhs_trim) {
                let lhs_ident = lhs_raw
                    .trim()
                    .rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .next()
                    .unwrap_or("");
                let cast = if int_vars.contains(lhs_ident) {
                    "int"
                } else if uint_vars.contains(lhs_ident) {
                    "uint"
                } else {
                    "float"
                };
                parts.push(format!("{lhs_raw}*= {cast}({rhs_trim})"));
                continue;
            }
        }
        parts.push(raw_stmt.to_string());
    }
    parts.join(";")
}

/// Rewrites HLSL implicit `vec3 *= g_Color4 ...` narrowing (e.g. `puppettexturechannels.frag`:
/// `albedo.rgb *= g_Color4 * max(1.0, v_TexCoordBlend.z);`) into `g_Color4.rgb`.
fn rewrite_vec3_mul_vec4_uniform_in_line(code: &str) -> String {
    if !code.contains("g_Color4") || code.contains("g_Color4.") {
        return code.to_string();
    }
    if let Some((lhs, _)) = code.split_once("*=") {
        let lhs_trim = lhs.trim();
        if lhs_trim.ends_with(".rgb") || lhs_trim.ends_with(".xyz") {
            return code.replace("g_Color4", "g_Color4.rgb");
        }
    }
    code.to_string()
}

/// Rewrites HLSL `static const ...` declarations into GLSL `const ...`.
fn rewrite_static_const_in_line(code: &str) -> String {
    let trimmed = code.trim_start();
    if let Some(rest) = trimmed.strip_prefix("static const ") {
        let indent = &code[..code.len() - trimmed.len()];
        return format!("{indent}const {rest}");
    }
    code.to_string()
}

/// Rewrites HLSL-style `for (int i = u_FloatUniform; i < u_OtherFloat; ...)` loop headers
/// into strict GLSL 450 `for (int i = int(u_FloatUniform); i < int(u_OtherFloat); ...)`
/// so workshop shaders with `"int": true` float uniforms compile cleanly via `naga`.
fn rewrite_int_for_loop_float_bounds(code: &str) -> String {
    let trimmed = code.trim_start();
    if !trimmed.starts_with("for") {
        return code.to_string();
    }
    let Some(open) = code.find('(') else {
        return code.to_string();
    };
    let Some(close) = code.rfind(')') else {
        return code.to_string();
    };
    if close <= open {
        return code.to_string();
    }
    let header = &code[open + 1..close];
    let parts: Vec<&str> = header.split(';').collect();
    if parts.len() != 3 {
        return code.to_string();
    }
    let init_trim = parts[0].trim();
    if !init_trim.starts_with("int ") {
        return code.to_string();
    }
    let cast_if_uniform = |expr: &str| -> String {
        let e = expr.trim();
        let is_plain_uniform =
            (e.starts_with("u_") || e.starts_with("g_")) && e.bytes().all(is_ident_byte);
        if is_plain_uniform {
            format!("int({e})")
        } else {
            e.to_string()
        }
    };
    let new_init = if let Some((lhs, rhs)) = init_trim.split_once('=') {
        format!("{} = {}", lhs.trim(), cast_if_uniform(rhs))
    } else {
        init_trim.to_string()
    };
    let cond_trim = parts[1].trim();
    let new_cond = if let Some((lhs, op, rhs)) = ["<=", ">=", "<", ">"]
        .iter()
        .find_map(|&op| cond_trim.split_once(op).map(|(l, r)| (l, op, r)))
    {
        format!("{} {op} {}", lhs.trim(), cast_if_uniform(rhs))
    } else {
        cond_trim.to_string()
    };
    format!(
        "{}({}; {}; {}){}",
        &code[..open],
        new_init,
        new_cond,
        parts[2].trim(),
        &code[close + 1..]
    )
}

/// Rewrites integer combo macros used directly as ternary conditions (`INVERT ? a : b` ->
/// `((INVERT) != 0) ? a : b`), which HLSL/GLSL-120 allow but strict GLSL 450 rejects.
fn rewrite_combo_ternary_in_line(code: &str, combos: &BTreeMap<String, i64>) -> String {
    if combos.is_empty() || !code.contains('?') {
        return code.to_string();
    }
    let bytes = code.as_bytes();
    let mut out = String::with_capacity(code.len() + 16);
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let start = i;
            while i < bytes.len() && is_ident_byte(bytes[i]) {
                i += 1;
            }
            let ident = &code[start..i];
            let prev_is_dot = start > 0 && bytes[start - 1] == b'.';
            if !prev_is_dot && combos.contains_key(ident) {
                let mut after = i;
                while after < bytes.len() && bytes[after].is_ascii_whitespace() {
                    after += 1;
                }
                if bytes.get(after) == Some(&b'?') {
                    out.push_str("((");
                    out.push_str(ident);
                    out.push_str(") != 0)");
                    continue;
                }
            }
            out.push_str(ident);
        } else {
            let Some(ch) = code[i..].chars().next() else { break; };
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

/// Rewrites HLSL implicit float-to-int initializers such as `int barLeft = step(a, b);`
/// or `int idx = floor(x);` into strict GLSL 450 `int barLeft = int(step(a, b));`.
fn rewrite_int_float_builtin_init(code: &str) -> String {
    let trimmed = code.trim();
    let is_int = trimmed.starts_with("int ");
    let is_uint = trimmed.starts_with("uint ");
    if (!is_int && !is_uint) || !trimmed.ends_with(");") {
        return code.to_string();
    }
    let Some(eq_idx) = code.find('=') else {
        return code.to_string();
    };
    let rhs = code[eq_idx + 1..].trim();
    let is_float_builtin = [
        "step(",
        "smoothstep(",
        "floor(",
        "ceil(",
        "round(",
        "trunc(",
        "fract(",
        "frac(",
        "saturate(",
        "mix(",
        "lerp(",
    ]
    .iter()
    .any(|prefix| rhs.starts_with(prefix));
    if !is_float_builtin {
        return code.to_string();
    }
    let Some(semi_idx) = code.rfind(';') else {
        return code.to_string();
    };
    let cast = if is_uint { "uint" } else { "int" };
    let expr = code[eq_idx + 1..semi_idx].trim();
    format!(
        "{} = {cast}({expr});{}",
        code[..eq_idx].trim_end(),
        &code[semi_idx + 1..]
    )
}

/// Rewrites `float|vec2|vec3 <ident> = <vec-producing call>(...);` (with no swizzle) ->
/// `.r` / `.rg` / `.rgb` / `.x`, covering HLSL implicit narrowing on `texture(...)`, `CAST*`, `vec*`.
fn rewrite_float_texture_init(code: &str) -> String {
    let trimmed = code.trim();
    if !trimmed.ends_with(");") {
        return code.to_string();
    }
    let tex_suffix = if trimmed.starts_with("float ") {
        ".r"
    } else if trimmed.starts_with("vec2 ") {
        ".rg"
    } else if trimmed.starts_with("vec3 ") {
        ".rgb"
    } else {
        return code.to_string();
    };
    let Some(eq_idx) = code.find('=') else {
        return code.to_string();
    };
    let rhs = code[eq_idx + 1..].trim();
    let suffix = if rhs.starts_with("texture(")
        || rhs.starts_with("textureLod(")
        || rhs.starts_with("textureGrad(")
    {
        tex_suffix
    } else if trimmed.starts_with("float ")
        && (rhs.starts_with("CAST2(")
            || rhs.starts_with("CAST3(")
            || rhs.starts_with("CAST4(")
            || rhs.starts_with("vec2(")
            || rhs.starts_with("vec3(")
            || rhs.starts_with("vec4("))
    {
        ".x"
    } else {
        return code.to_string();
    };
    // Verify the opening `(` of the call matches the final `)` right before `;`.
    if let Some(open_rel) = rhs.find('(') {
        let mut depth = 0usize;
        let mut closes_at_end = false;
        for (idx, b) in rhs.bytes().enumerate().skip(open_rel) {
            match b {
                b'(' => depth += 1,
                b')' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        closes_at_end = idx + 2 == rhs.len() && rhs.ends_with(");");
                        break;
                    }
                }
                _ => {}
            }
        }
        if closes_at_end && let Some(semi_idx) = code.rfind(';') {
            let mut fixed = String::with_capacity(code.len() + suffix.len());
            fixed.push_str(&code[..semi_idx]);
            fixed.push_str(suffix);
            fixed.push_str(&code[semi_idx..]);
            return fixed;
        }
    }
    code.to_string()
}

/// Rewrites HLSL parenthesized boolean arithmetic `(a < b) * x` -> `float(a < b) * x`.
fn rewrite_bool_arith_in_line(code: &str) -> String {
    let bytes = code.as_bytes();
    let mut out = String::with_capacity(code.len() + 16);
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == b'(' {
            // Check token before `(`: must NOT be an identifier (`if(`, `float(`, `foo(`).
            let mut prev = i;
            while prev > 0 && bytes[prev - 1].is_ascii_whitespace() {
                prev -= 1;
            }
            let prev_is_ident = prev > 0 && is_ident_byte(bytes[prev - 1]);
            let prev_is_arith = prev > 0 && matches!(bytes[prev - 1], b'*' | b'/' | b'+' | b'-');

            if !prev_is_ident {
                // Find matching `)` and scan top-level operators inside `(...)`.
                let mut depth = 0usize;
                let mut close = None;
                let mut has_cmp = false;
                let mut has_disallowed = false;
                let mut k = i + 1;
                while k < bytes.len() {
                    match bytes[k] {
                        b'(' => depth += 1,
                        b')' => {
                            if depth == 0 {
                                close = Some(k);
                                break;
                            }
                            depth -= 1;
                        }
                        b'<' | b'>' if depth == 0 => {
                            has_cmp = true;
                        }
                        b'=' | b'!' if depth == 0 && bytes.get(k + 1) == Some(&b'=') => {
                            has_cmp = true;
                            k += 1;
                        }
                        b'?' | b',' | b';' if depth == 0 => {
                            has_disallowed = true;
                        }
                        _ => {}
                    }
                    k += 1;
                }

                if let Some(close_idx) = close
                    && has_cmp
                    && !has_disallowed
                {
                    let mut after = close_idx + 1;
                    while after < bytes.len() && bytes[after].is_ascii_whitespace() {
                        after += 1;
                    }
                    let next_ch = bytes.get(after).copied();
                    let next_is_arith = matches!(next_ch, Some(b'*' | b'/' | b'+' | b'-'));
                    let next_is_ternary = next_ch == Some(b'?');
                    if (prev_is_arith || next_is_arith) && !next_is_ternary {
                        out.push_str("float(");
                        out.push_str(&code[i + 1..close_idx]);
                        out.push(')');
                        i = close_idx + 1;
                        continue;
                    }
                }
            }
        }
        let Some(ch) = code[i..].chars().next() else { break; };
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

/// Rewrites HLSL-style modulo expressions inside `uint <var> = <lhs> % <rhs>;` declarations
/// (e.g. `uint barFreq1 = frequency % RESOLUTION;` and `uint barFreq2 = (barFreq1 + 1) % RESOLUTION;`
/// in Workshop audio visualizers like `Simple_Audio_Bars`) into strict GLSL 450 `uint` arithmetic.
fn rewrite_uint_modulo_in_line(code: &str) -> String {
    let trimmed = code.trim_start();
    let indent_len = code.len() - trimmed.len();
    let indent = &code[..indent_len];
    let Some(rest) = trimmed.strip_prefix("uint ") else {
        return code.to_string();
    };
    let Some(eq_idx) = rest.find('=') else {
        return code.to_string();
    };
    let lhs_decl = rest[..eq_idx].trim();
    if lhs_decl.is_empty() || !lhs_decl.bytes().all(is_ident_byte) {
        return code.to_string();
    }
    let rhs_with_semi = rest[eq_idx + 1..].trim();
    let Some(rhs) = rhs_with_semi.strip_suffix(';') else {
        return code.to_string();
    };
    let mut depth = 0usize;
    let mut mod_idx = None;
    for (idx, b) in rhs.bytes().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            b'%' if depth == 0 => {
                mod_idx = Some(idx);
                break;
            }
            _ => {}
        }
    }
    let Some(pct) = mod_idx else {
        return code.to_string();
    };
    let left_expr = rewrite_bare_int_literals_to_uint(rhs[..pct].trim());
    let right_expr = rewrite_bare_int_literals_to_uint(rhs[pct + 1..].trim());
    format!("{indent}uint {lhs_decl} = uint({left_expr}) % uint({right_expr});")
}

fn rewrite_bare_int_literals_to_uint(expr: &str) -> String {
    let bytes = expr.as_bytes();
    let mut out = String::with_capacity(expr.len() + 16);
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit()
            && (i == 0 || (!is_ident_byte(bytes[i - 1]) && bytes[i - 1] != b'.'))
        {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            let is_float_or_suffixed = i < bytes.len()
                && matches!(bytes[i], b'.' | b'e' | b'E' | b'u' | b'U' | b'f' | b'F');
            if is_float_or_suffixed {
                out.push_str(&expr[start..i]);
            } else {
                out.push_str("uint(");
                out.push_str(&expr[start..i]);
                out.push(')');
            }
            continue;
        }
        let Some(ch) = expr[i..].chars().next() else { break; };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Returns `true` if `ident` appears in `src` as a standalone identifier NOT immediately
/// followed by `[` (e.g. passed by value to a helper function like `CreateAudioResponse(arr, ...)`).
pub(super) fn has_bare_array_identifier(src: &str, ident: &str) -> bool {
    let bytes = src.as_bytes();
    let needle = ident.as_bytes();
    if needle.is_empty() || bytes.len() < needle.len() {
        return false;
    }
    let mut i = 0;
    while i + needle.len() <= bytes.len() {
        if &bytes[i..i + needle.len()] == needle {
            let prev_ok = i == 0 || !is_ident_byte(bytes[i - 1]);
            let after = i + needle.len();
            let next_ok = after == bytes.len() || !is_ident_byte(bytes[after]);
            if prev_ok && next_ok {
                let mut k = after;
                while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                    k += 1;
                }
                if k >= bytes.len() || bytes[k] != b'[' {
                    return true;
                }
            }
            i = after;
            continue;
        }
        i += 1;
    }
    false
}

/// Injects scalar array copy loops at the start of `void main() {` for unpacked std140 arrays.
pub(super) fn inject_scalar_array_unpack_in_main(src: &str, arrays: &[(String, String, usize)]) -> String {
    let Some(main_pos) = src.find("void main") else {
        return src.to_string();
    };
    let Some(rel_brace) = src[main_pos..].find('{') else {
        return src.to_string();
    };
    let insert_at = main_pos + rel_brace + 1;
    let mut init_code = String::new();
    init_code.push('\n');
    for (idx, (name, _, len)) in arrays.iter().enumerate() {
        init_code.push_str(&format!(
            "    for (int _we_ai{idx} = 0; _we_ai{idx} < {len}; ++_we_ai{idx}) {{ {name}[_we_ai{idx}] = _we_ubo_{name}[_we_ai{idx}]; }}\n"
        ));
    }
    let mut out = String::with_capacity(src.len() + init_code.len());
    out.push_str(&src[..insert_at]);
    out.push_str(&init_code);
    out.push_str(&src[insert_at..]);
    out
}

/// Rewrites scalar/vec2 uniform arrays inside `_WeUniforms` from `array<f32, N>`
/// (illegal in WGSL `var<uniform>` due to the 16-byte uniform array stride rule)
/// into `array<vec4<f32>, N>` (exact same `std140` 16-byte element stride!) and
/// appends `.x` (or `.xy`) to indexed reads of those members.
pub(super) fn patch_wgsl_uniform_scalar_arrays(wgsl: &str, uniforms: &[ReflectedUniform]) -> String {
    let mut scalar_arrays: Vec<(String, &str, &str)> = Vec::new(); // (field_name, wgsl_elem_type, swizzle)
    for u in uniforms {
        if u.array_suffix.is_none() {
            continue;
        }
        let info = match u.glsl_type.as_str() {
            "float" => Some(("f32", "vec4<f32>", ".x")),
            "int" => Some(("i32", "vec4<i32>", ".x")),
            "uint" => Some(("u32", "vec4<u32>", ".x")),
            "vec2" => Some(("vec2<f32>", "vec4<f32>", ".xy")),
            _ => None,
        };
        if let Some((from_ty, _to_ty, swizzle)) = info {
            scalar_arrays.push((u.name.clone(), from_ty, swizzle));
            scalar_arrays.push((format!("_we_ubo_{}", u.name), from_ty, swizzle));
        }
    }
    if scalar_arrays.is_empty() {
        return wgsl.to_string();
    }

    // Detect the WGSL uniform variable name (`var<uniform> <var>: _WeUniforms;`).
    let mut uniform_var = String::from("global");
    for line in wgsl.lines() {
        if let Some(after) = line.split("var<uniform>").nth(1)
            && let Some(colon) = after.find(':')
        {
            let rest = after[colon + 1..].trim();
            if rest.starts_with("_WeUniforms") {
                uniform_var = after[..colon].trim().to_string();
                break;
            }
        }
    }

    let mut out = wgsl.to_string();
    for (name, from_ty, swizzle) in scalar_arrays {
        let to_ty = match from_ty {
            "i32" => "vec4<i32>",
            "u32" => "vec4<u32>",
            _ => "vec4<f32>",
        };
        // 1. Patch member declaration ONLY inside `struct _WeUniforms { ... }` (never `var<private>`):
        //    `    name: array<f32, 64>` -> `    name: array<vec4<f32>, 64>`
        if let Some(struct_start) = out.find("struct _WeUniforms")
            && let Some(rel_end) = out[struct_start..].find('}')
        {
            let struct_end = struct_start + rel_end;
            let decl_needle = format!(" {name}: array<{from_ty},");
            let decl_repl = format!(" {name}: array<{to_ty},");
            let patched_struct = out[struct_start..struct_end].replace(&decl_needle, &decl_repl);
            out.replace_range(struct_start..struct_end, &patched_struct);
        }

        // 2. Patch indexed reads: `<uniform_var>.<name>[...]` -> `<uniform_var>.<name>[...].x`
        let access_needle = format!("{uniform_var}.{name}[");
        let mut patched = String::with_capacity(out.len() + 64);
        let bytes = out.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if out[i..].starts_with(&access_needle) {
                let bracket_start = i + access_needle.len() - 1;
                let mut depth = 0usize;
                let mut j = bracket_start;
                while j < bytes.len() {
                    match bytes[j] {
                        b'[' => depth += 1,
                        b']' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b']' {
                    patched.push_str(&out[i..=j]);
                    patched.push_str(swizzle);
                    i = j + 1;
                    continue;
                }
            }
            let Some(ch) = out[i..].chars().next() else { break; };
            patched.push(ch);
            i += ch.len_utf8();
        }
        out = patched;
    }
    out
}

