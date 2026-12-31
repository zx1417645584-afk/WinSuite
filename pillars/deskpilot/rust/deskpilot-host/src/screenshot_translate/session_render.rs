//! TranslateSession geometry, OCR/AI job dispatch & DirectComposition Liquid Glass renderer.

use super::*;

impl TranslateSession {
    pub(super) fn handle_centers(&self) -> [(DragMode, f32, f32); 8] {
        let l = self.sel_x as f32;
        let t = self.sel_y as f32;
        let r = (self.sel_x + self.sel_w) as f32;
        let b = (self.sel_y + self.sel_h) as f32;
        let mx = (l + r) * 0.5;
        let my = (t + b) * 0.5;
        [
            (DragMode::ResizeNW, l, t),
            (DragMode::ResizeN, mx, t),
            (DragMode::ResizeNE, r, t),
            (DragMode::ResizeE, r, my),
            (DragMode::ResizeSE, r, b),
            (DragMode::ResizeS, mx, b),
            (DragMode::ResizeSW, l, b),
            (DragMode::ResizeW, l, my),
        ]
    }

    pub(super) fn hit_test_handle(&self, x: f32, y: f32) -> Option<DragMode> {
        if self.pinned || !self.has_selection {
            return None;
        }
        for (mode, hx, hy) in self.handle_centers() {
            let dx = x - hx;
            let dy = y - hy;
            if dx * dx + dy * dy <= 9.0 * 9.0 {
                return Some(mode);
            }
        }
        None
    }

    pub(super) fn set_toast(&mut self, msg: &str) {
        self.toast_text = msg.to_string();
        if !self.hwnd.is_null() {
            unsafe {
                SetTimer(self.hwnd, TIMER_TOAST_ID, 1800, None);
            }
        }
    }

    pub(super) fn set_busy(&mut self, busy: bool) {
        self.is_busy = busy;
        if !self.hwnd.is_null() {
            unsafe {
                if busy {
                    SetTimer(self.hwnd, TIMER_LOADING_ID, 33, None);
                } else {
                    KillTimer(self.hwnd, TIMER_LOADING_ID);
                }
            }
        }
    }

    pub(super) fn src_lang_label(&self) -> String {
        if self.is_busy && self.blocks.is_empty() {
            "识别中…".to_string()
        } else if self.source_lang.eq_ignore_ascii_case("auto") || self.source_lang.is_empty() {
            if !self.detected_lang.is_empty() {
                format!("检测到{}", get_compact_language_label(&self.detected_lang, false))
            } else {
                "自动检测".to_string()
            }
        } else {
            get_compact_language_label(&self.source_lang, false).to_string()
        }
    }

    pub(super) fn dst_lang_label(&self) -> &'static str {
        get_compact_language_label(&self.target_lang, true)
    }

    pub(super) fn start_ocr_and_translate(&mut self, model_tier_override: Option<&str>, reuse_cached_ocr: bool) {
        if self.crop_bgra.is_empty() || self.crop_w < 12 || self.crop_h < 12 {
            return;
        }
        let req_gen = ACTIVE_REQ_GEN.fetch_add(1, Ordering::AcqRel) + 1;
        self.set_busy(true);
        self.error_text.clear();
        if self.drawer_mode == DrawerMode::Error {
            self.drawer_mode = DrawerMode::None;
        }

        let (ai_cfg, tr_cfg) = load_fresh_translate_config();
        let bgra = self.crop_bgra.clone();
        let cw = self.crop_w;
        let ch = self.crop_h;
        let src_lang = self.source_lang.clone();
        let dst_lang = self.target_lang.clone();
        let tier_owned = model_tier_override.map(String::from);
        let existing_blocks = if reuse_cached_ocr {
            if !self.cached_ocr_blocks.is_empty() {
                Some(self.cached_ocr_blocks.clone())
            } else if !self.blocks.is_empty() {
                Some(self.blocks.clone())
            } else {
                None
            }
        } else {
            None
        };
        let slot = Arc::clone(&self.pending_tr);
        let hwnd_raw = self.hwnd as usize;

        thread::spawn(move || {
            let blocks_res = match existing_blocks {
                Some(b) => Ok(b),
                None => recognize_blocks_winrt_ocr(&bgra, cw, ch, &src_lang),
            };
            let (ocr_blocks, outcome) = match blocks_res {
                Err(e) => (Vec::new(), Err(e)),
                Ok(blocks) if blocks.is_empty() => (
                    Vec::new(),
                    Err("框选区域内未识别到文字，可拖动红框四角调整范围。".to_string()),
                ),
                Ok(blocks) => {
                    let cached = blocks.clone();
                    let res = translate_ocr_blocks(
                        &ai_cfg,
                        &tr_cfg,
                        &src_lang,
                        &dst_lang,
                        tier_owned.as_deref(),
                        blocks,
                    );
                    (cached, res)
                }
            };
            if let Ok(mut guard) = slot.lock() {
                *guard = Some(PendingOcrTranslateResult {
                    req_gen,
                    ocr_blocks,
                    outcome,
                });
            }
            if hwnd_raw != 0 {
                unsafe {
                    PostMessageW(hwnd_raw as HWND, WM_TR_JOB_DONE, 0, 0);
                }
            }
        });
    }

    pub(super) fn start_ai_drawer_job(&mut self, mode: DrawerMode, action: &'static str, title: &'static str) {
        if self.original_text.is_empty() && self.translated_text.is_empty() {
            self.set_toast("请等待文字识别完成");
            return;
        }
        let req_gen = ACTIVE_AI_GEN.fetch_add(1, Ordering::AcqRel) + 1;
        self.drawer_mode = mode;
        self.drawer_title = title.to_string();
        self.drawer_text = "DeepSeek 正在生成中…".to_string();
        self.drawer_scroll = 0.0;
        self.resize_pinned_window_if_needed();

        let (ai_cfg, _) = load_fresh_translate_config();
        let src = self.original_text.clone();
        let tr = self.translated_text.clone();
        let dst_lang = self.target_lang.clone();
        let slot = Arc::clone(&self.pending_ai);
        let hwnd_raw = self.hwnd as usize;

        thread::spawn(move || {
            let res = run_deepseek_ai_drawer_action(&ai_cfg, action, &src, &tr, &dst_lang);
            if let Ok(mut guard) = slot.lock() {
                *guard = Some(PendingAiDrawerResult {
                    req_gen,
                    title: title.to_string(),
                    result: res,
                });
            }
            if hwnd_raw != 0 {
                unsafe {
                    PostMessageW(hwnd_raw as HWND, WM_TR_AI_DONE, 0, 0);
                }
            }
        });
    }

    pub(super) fn open_extract_drawer(&mut self) {
        self.drawer_mode = DrawerMode::Extract;
        self.drawer_scroll = 0.0;
        if self.extract_trans_mode {
            self.drawer_title = "提取译文".to_string();
            self.drawer_text = if self.translated_text.is_empty() {
                "译文尚未生成".to_string()
            } else {
                self.translated_text.clone()
            };
        } else {
            self.drawer_title = "提取原文 (OCR)".to_string();
            self.drawer_text = if self.original_text.is_empty() {
                "暂无识别原文".to_string()
            } else {
                self.original_text.clone()
            };
        }
        self.resize_pinned_window_if_needed();
    }

    pub(super) fn enter_pinned_mode(&mut self) {
        if self.pinned || !self.has_selection {
            return;
        }
        // Release full-screen frozen bitmaps immediately (0 wasted background memory!)
        let screen_sel_x = self.win_x + self.sel_x;
        let screen_sel_y = self.win_y + self.sel_y;
        self.raw_bgra.clear();
        self.raw_bgra.shrink_to_fit();
        self.dim_bgra.clear();
        self.dim_bgra.shrink_to_fit();
        self.pinned = true;
        self.pinned_topmost = true;
        self.open_menu = OpenMenu::None;
        // Preserve negative coordinates on secondary monitors; active-monitor clamp happens next!
        self.win_x = screen_sel_x - PIN_PAD;
        self.win_y = screen_sel_y - PIN_PAD;
        self.sel_x = PIN_PAD;
        self.sel_y = PIN_PAD;
        self.last_drag_glass_render = None;
        self.resize_pinned_window_if_needed();
        self.set_toast("✓ 已贴图置顶，可拖动自由移动");
    }

    pub(super) fn resize_pinned_window_if_needed(&mut self) {
        if !self.pinned || self.hwnd.is_null() {
            return;
        }
        let cmp_w = if self.compare_enabled {
            (self.sel_w as f32).clamp(260.0, 440.0) as i32 + 10
        } else {
            0
        };
        let tb_w = 780;
        let content_w = (self.sel_w + cmp_w).max(tb_w);
        let drawer_h = if self.drawer_mode != DrawerMode::None { 176 } else { 0 };
        let menu_extra_h = if self.open_menu != OpenMenu::None { 220 } else { 0 };
        let extra_h = drawer_h.max(menu_extra_h);
        let new_w = content_w + PIN_PAD * 2;
        let new_h = self.sel_h + (TOOLBAR_GAP + TOOLBAR_H) as i32 + extra_h + PIN_PAD * 2 + 8;

        let anchor = POINT {
            x: self.win_x + self.sel_x + self.sel_w / 2,
            y: self.win_y + self.sel_y + self.sel_h / 2,
        };
        let (wl, wt, wr, wb) = get_monitor_work_area_for_point(anchor);
        let (cx, cy) = clamp_rect_to_work_area(self.win_x, self.win_y, new_w, new_h, wl, wt, wr, wb);
        self.win_x = cx;
        self.win_y = cy;
        self.win_w = new_w;
        self.win_h = new_h;
        unsafe {
            let z = if self.pinned_topmost { HWND_TOPMOST } else { HWND_NOTOPMOST };
            SetWindowPos(
                self.hwnd,
                z,
                self.win_x,
                self.win_y,
                self.win_w,
                self.win_h,
                SWP_SHOWWINDOW,
            );
        }
    }

    pub(super) fn render(&mut self) {
        let mut bank = core::mem::take(&mut self.glass_plates);
        self.render_with_bank(&mut bank);
        self.glass_plates = bank;
    }

    pub(super) fn render_with_bank(&mut self, bank: &mut GlassPlateBank) {
        if self.hwnd.is_null() || self.dcomp_host.is_null() {
            return;
        }
        let ww = self.win_w.max(1);
        let wh = self.win_h.max(1);
        let wwf = ww as f32;
        let whf = wh as f32;

        self.hit_rects.clear();
        self.compare_rect = None;
        self.drawer_rect = None;
        self.menu_rect = None;
        self.menu_items.clear();

        let mut prims: Vec<OverlayPrimitive<'_>> = Vec::with_capacity(96);

        // 1. Background (full dimmed screen in overlay mode; transparent in pinned mode)
        if !self.pinned && !self.dim_bgra.is_empty() {
            prims.push(OverlayPrimitive::Bitmap(OverlayBitmapLayer {
                pbgra: &self.dim_bgra,
                src_w: self.raw_w as u32,
                src_h: self.raw_h as u32,
                src_rect: None,
                dst_left: 0.0,
                dst_top: 0.0,
                dst_right: wwf,
                dst_bottom: whf,
                opacity: 1.0,
            }));
        }

        // 2. Capture hint pill before first drag (Optical Liquid Glass)
        if !self.has_selection && !self.pinned {
            let pill_w = 436.0;
            let pill_h = 38.0;
            let pl = (wwf - pill_w) * 0.5;
            let pt = 28.0;
            let hint_pbgra = ensure_optical_glass_slot(
                &mut bank.hint,
                &mut bank.crisp_scratch,
                &mut bank.blur_scratch_buf,
                &mut bank.blur_scratch,
                &self.glass,
                self.pinned,
                self.win_x,
                self.win_y,
                &self.dim_bgra,
                self.raw_w,
                self.raw_h,
                pl,
                pt,
                pill_w,
                pill_h,
                19.0,
            );
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: pl - 2.0,
                top: pt + 2.0,
                right: pl + pill_w + 2.0,
                bottom: pt + pill_h + 5.0,
                radius: 21.0,
                fill_argb: 0x4800_0000,
                border_argb: 0,
                border_width: 0.0,
            }));
            prims.push(OverlayPrimitive::Bitmap(OverlayBitmapLayer {
                pbgra: hint_pbgra,
                src_w: pill_w as u32,
                src_h: pill_h as u32,
                src_rect: None,
                dst_left: pl,
                dst_top: pt,
                dst_right: pl + pill_w,
                dst_bottom: pt + pill_h,
                opacity: 1.0,
            }));
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: pl,
                top: pt,
                right: pl + pill_w,
                bottom: pt + pill_h,
                radius: 19.0,
                fill_argb: 0,
                border_argb: 0x52FF_FFFF,
                border_width: 1.0,
            }));
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: "✦ 拖动框选屏幕文字立即识别并翻译 · 右键或 Esc 取消".to_string(),
                left: pl,
                top: pt,
                right: pl + pill_w,
                bottom: pt + pill_h,
                font_size: 13.5,
                bold: true,
                color_argb: 0xFFF8_FAFC,
                align: OverlayTextAlign::Center,
                valign_top: false,
                wrap: false,
                ellipsis: false,
            }));
            let _ = self.glass.dcomp_present_primitives(self.dcomp_host, ww, wh, 0.0, &prims);
            return;
        }

        // 3. Bright Selection Box + In-Place Translated Overlay
        let sx = self.sel_x as f32;
        let sy = self.sel_y as f32;
        let sw = self.sel_w.max(1) as f32;
        let sh = self.sel_h.max(1) as f32;

        // Soft drop shadow halo in pinned mode
        if self.pinned {
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: sx - 3.0,
                top: sy - 2.0,
                right: sx + sw + 3.0,
                bottom: sy + sh + 5.0,
                radius: 6.0,
                fill_argb: 0x5500_0000,
                border_argb: 0,
                border_width: 0.0,
            }));
        }

        if self.drag_mode != DragMode::None && !self.pinned && !self.raw_bgra.is_empty() {
            // Live crisp crop from full frozen screen during drag/resize
            prims.push(OverlayPrimitive::Bitmap(OverlayBitmapLayer {
                pbgra: &self.raw_bgra,
                src_w: self.raw_w as u32,
                src_h: self.raw_h as u32,
                src_rect: Some((sx, sy, sx + sw, sy + sh)),
                dst_left: sx,
                dst_top: sy,
                dst_right: sx + sw,
                dst_bottom: sy + sh,
                opacity: 1.0,
            }));
        } else if !self.crop_bgra.is_empty() {
            prims.push(OverlayPrimitive::Bitmap(OverlayBitmapLayer {
                pbgra: &self.crop_bgra,
                src_w: self.crop_w as u32,
                src_h: self.crop_h as u32,
                src_rect: None,
                dst_left: sx,
                dst_top: sy,
                dst_right: sx + sw,
                dst_bottom: sy + sh,
                opacity: 1.0,
            }));

            // In-place seamless translated overlay directly over original text!
            let want_overlay =
                !self.compare_enabled && self.show_overlay_image && self.drag_mode == DragMode::None;
            if want_overlay && !self.blocks.is_empty() {
                prims.push(OverlayPrimitive::PushClip {
                    left: sx,
                    top: sy,
                    right: sx + sw,
                    bottom: sy + sh,
                });
                let scale_x = sw / (self.crop_w.max(1) as f32);
                let scale_y = sh / (self.crop_h.max(1) as f32);

                // Pass 1: 100% opaque perimeter-sampled background erase fills (ZERO bleed-through)
                for blk in &self.blocks {
                    if !blk.should_paint {
                        continue;
                    }
                    let (el, et, er, eb) = blk.erase_rect;
                    prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                        left: sx + el * scale_x,
                        top: sy + et * scale_y,
                        right: sx + er * scale_x,
                        bottom: sy + eb * scale_y,
                        radius: 0.0,
                        fill_argb: blk.bg_argb,
                        border_argb: 0,
                        border_width: 0.0,
                    }));
                    if let Some((xl, xt, xr, xb)) = blk.ext_bg_rect {
                        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                            left: sx + xl * scale_x,
                            top: sy + xt * scale_y,
                            right: sx + xr * scale_x,
                            bottom: sy + xb * scale_y,
                            radius: 0.0,
                            fill_argb: blk.bg_argb,
                            border_argb: 0,
                            border_width: 0.0,
                        }));
                    }
                }
                // Pass 2: Crisp hardware DirectWrite translated text
                for blk in &self.blocks {
                    if !blk.should_paint {
                        continue;
                    }
                    let (dl, dt, dr, db) = blk.draw_rect;
                    prims.push(OverlayPrimitive::Text(OverlayRichText {
                        text: blk.translated_text.clone(),
                        left: sx + dl * scale_x,
                        top: sy + dt * scale_y,
                        right: sx + dr * scale_x,
                        bottom: sy + db * scale_y,
                        font_size: blk.font_size * scale_y,
                        bold: false,
                        color_argb: blk.fg_argb,
                        align: if blk.center_align {
                            OverlayTextAlign::Center
                        } else {
                            OverlayTextAlign::Leading
                        },
                        valign_top: !blk.single_line,
                        wrap: !blk.single_line,
                        ellipsis: false,
                    }));
                }
                prims.push(OverlayPrimitive::PopClip);
            }
        }

        // Animated coral-red loading shimmer bar along top of selection
        if self.is_busy {
            let bar_w = (sw * 0.34).clamp(48.0, 180.0);
            let travel = sw + bar_w;
            let bar_l = sx + (self.loading_phase % 1.0) * travel - bar_w;
            prims.push(OverlayPrimitive::PushClip {
                left: sx,
                top: sy,
                right: sx + sw,
                bottom: sy + 4.0,
            });
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: sx,
                top: sy,
                right: sx + sw,
                bottom: sy + 3.0,
                radius: 0.0,
                fill_argb: 0x45F0_4E3E,
                border_argb: 0,
                border_width: 0.0,
            }));
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: bar_l,
                top: sy,
                right: bar_l + bar_w,
                bottom: sy + 3.0,
                radius: 1.5,
                fill_argb: COL_CORAL,
                border_argb: 0,
                border_width: 0.0,
            }));
            prims.push(OverlayPrimitive::PopClip);
        }

        // Coral-red selection border + 8 circular resize handles (in Overlay Mode)
        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
            left: sx - 1.0,
            top: sy - 1.0,
            right: sx + sw + 1.0,
            bottom: sy + sh + 1.0,
            radius: if self.pinned { 3.0 } else { 0.0 },
            fill_argb: 0,
            border_argb: if self.pinned { COL_TOOLBAR_BORDER } else { COL_CORAL },
            border_width: if self.pinned { 1.0 } else { 2.0 },
        }));

        if !self.pinned {
            for (_, hx, hy) in self.handle_centers() {
                prims.push(OverlayPrimitive::Ellipse(OverlayEllipse {
                    cx: hx,
                    cy: hy,
                    rx: 4.2,
                    ry: 4.2,
                    fill_argb: 0xFFFF_FFFF,
                    border_argb: COL_CORAL,
                    border_width: 1.6,
                }));
            }
        }

        // Size badge while dragging a selection (Optical Liquid Glass)
        if self.drag_mode != DragMode::None && !self.pinned {
            let badge = format!("{} × {}", self.sel_w, self.sel_h);
            let bl = sx;
            let bt = (sy - 28.0).max(6.0);
            let badge_pbgra = ensure_optical_glass_slot(
                &mut bank.badge,
                &mut bank.crisp_scratch,
                &mut bank.blur_scratch_buf,
                &mut bank.blur_scratch,
                &self.glass,
                self.pinned,
                self.win_x,
                self.win_y,
                &self.dim_bgra,
                self.raw_w,
                self.raw_h,
                bl,
                bt,
                96.0,
                22.0,
                8.0,
            );
            prims.push(OverlayPrimitive::Bitmap(OverlayBitmapLayer {
                pbgra: badge_pbgra,
                src_w: 96,
                src_h: 22,
                src_rect: None,
                dst_left: bl,
                dst_top: bt,
                dst_right: bl + 96.0,
                dst_bottom: bt + 22.0,
                opacity: 1.0,
            }));
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: bl,
                top: bt,
                right: bl + 96.0,
                bottom: bt + 22.0,
                radius: 8.0,
                fill_argb: 0,
                border_argb: 0x52FF_FFFF,
                border_width: 1.0,
            }));
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: badge,
                left: bl,
                top: bt,
                right: bl + 96.0,
                bottom: bt + 22.0,
                font_size: 11.5,
                bold: true,
                color_argb: 0xFFFF_FFFF,
                align: OverlayTextAlign::Center,
                valign_top: false,
                wrap: false,
                ellipsis: false,
            }));
            let _ = self.glass.dcomp_present_primitives(self.dcomp_host, ww, wh, 0.0, &prims);
            return;
        }

        // 4. Side-by-Side Compare Panel (when 对照 is ON, Optical Liquid Glass)
        if self.compare_enabled {
            let cmp_w = sw.clamp(260.0, 440.0);
            let cmp_h = sh.max(110.0);
            let mut cl = sx + sw + 10.0;
            if !self.pinned && cl + cmp_w > wwf - 10.0 {
                cl = (sx - cmp_w - 10.0).max(10.0);
            }
            let ct = sy;
            self.compare_rect = Some((cl, ct, cl + cmp_w, ct + cmp_h));

            let cmp_pbgra = ensure_optical_glass_slot(
                &mut bank.compare,
                &mut bank.crisp_scratch,
                &mut bank.blur_scratch_buf,
                &mut bank.blur_scratch,
                &self.glass,
                self.pinned,
                self.win_x,
                self.win_y,
                &self.dim_bgra,
                self.raw_w,
                self.raw_h,
                cl,
                ct,
                cmp_w,
                cmp_h,
                12.0,
            );
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: cl - 2.0,
                top: ct + 2.0,
                right: cl + cmp_w + 2.0,
                bottom: ct + cmp_h + 6.0,
                radius: 14.0,
                fill_argb: 0x4A00_0000,
                border_argb: 0,
                border_width: 0.0,
            }));
            prims.push(OverlayPrimitive::Bitmap(OverlayBitmapLayer {
                pbgra: cmp_pbgra,
                src_w: (cmp_w.round() as i32).max(16) as u32,
                src_h: (cmp_h.round() as i32).max(16) as u32,
                src_rect: None,
                dst_left: cl,
                dst_top: ct,
                dst_right: cl + (cmp_w.round() as i32).max(16) as f32,
                dst_bottom: ct + (cmp_h.round() as i32).max(16) as f32,
                opacity: 1.0,
            }));
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: cl,
                top: ct,
                right: cl + cmp_w,
                bottom: ct + cmp_h,
                radius: 12.0,
                fill_argb: 0,
                border_argb: COL_TOOLBAR_BORDER,
                border_width: 1.0,
            }));
            let heading = format!("译文对照 · {}", self.dst_lang_label());
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: heading,
                left: cl + 12.0,
                top: ct + 4.0,
                right: cl + cmp_w - 78.0,
                bottom: ct + 30.0,
                font_size: 11.5,
                bold: true,
                color_argb: COL_TEXT_MUTED,
                align: OverlayTextAlign::Leading,
                valign_top: false,
                wrap: false,
                ellipsis: true,
            }));
            let copy_rc = HitRect {
                id: BtnId::CompareCopy,
                left: cl + cmp_w - 72.0,
                top: ct + 5.0,
                right: cl + cmp_w - 8.0,
                bottom: ct + 27.0,
            };
            self.hit_rects.push(copy_rc);
            if self.hovered_btn == Some(BtnId::CompareCopy) {
                prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                    left: copy_rc.left,
                    top: copy_rc.top,
                    right: copy_rc.right,
                    bottom: copy_rc.bottom,
                    radius: 4.0,
                    fill_argb: COL_BTN_HOVER,
                    border_argb: 0,
                    border_width: 0.0,
                }));
            }
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: "复制双语".to_string(),
                left: copy_rc.left,
                top: copy_rc.top,
                right: copy_rc.right,
                bottom: copy_rc.bottom,
                font_size: 11.5,
                bold: true,
                color_argb: COL_CORAL,
                align: OverlayTextAlign::Center,
                valign_top: false,
                wrap: false,
                ellipsis: false,
            }));
            prims.push(OverlayPrimitive::Line(OverlayLine {
                x1: cl + 1.0,
                y1: ct + 31.0,
                x2: cl + cmp_w - 1.0,
                y2: ct + 31.0,
                color_argb: COL_DIVIDER,
                stroke_width: 1.0,
            }));

            let body_text = if !self.translated_text.is_empty() {
                self.translated_text.clone()
            } else if !self.error_text.is_empty() {
                self.error_text.clone()
            } else if self.is_busy {
                "正在识别并翻译…".to_string()
            } else {
                String::new()
            };
            let body_l = cl + 12.0;
            let body_t = ct + 38.0;
            let body_r = cl + cmp_w - 12.0;
            let body_b = ct + cmp_h - 10.0;
            let (_, text_h) = measure_text_size(&body_text, 13.5, false, (body_r - body_l).max(40.0), true);
            let max_scroll = (text_h - (body_b - body_t)).max(0.0);
            self.compare_scroll = self.compare_scroll.clamp(0.0, max_scroll);

            prims.push(OverlayPrimitive::PushClip {
                left: body_l,
                top: body_t,
                right: body_r,
                bottom: body_b,
            });
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: body_text,
                left: body_l,
                top: body_t - self.compare_scroll,
                right: body_r,
                bottom: body_t - self.compare_scroll + text_h.max(body_b - body_t) + 24.0,
                font_size: 13.5,
                bold: false,
                color_argb: 0xFFF1_F5F9,
                align: OverlayTextAlign::Leading,
                valign_top: true,
                wrap: true,
                ellipsis: false,
            }));
            prims.push(OverlayPrimitive::PopClip);
        }

        // 5. Sleek Youdao-Style Dark Floating Toolbar (#2B2D30, 44px height)
        let src_lbl = format!("{} ⌄", self.src_lang_label());
        let dst_lbl = format!("{} ⌄", self.dst_lang_label());
        let src_w = (measure_text_size(&src_lbl, 12.5, false, 200.0, false).0 + 18.0).clamp(72.0, 124.0);
        let dst_w = (measure_text_size(&dst_lbl, 12.5, false, 160.0, false).0 + 18.0).clamp(66.0, 108.0);
        let tb_w = 10.0
            + src_w + 2.0 + 26.0 + 2.0 + dst_w + 15.0 // langs + swap + div
            + 66.0 + 4.0 + 30.0 + 4.0 + 34.0 + 15.0  // compare + orig/trans + copy + div
            + 34.0 + 4.0 + 34.0 + 4.0 + 34.0 + 4.0 + 28.0 + 15.0 // panel + pin + refresh + close + div
            + 92.0 + 6.0 + 48.0 + 6.0 + 48.0 + 6.0 + 58.0 + 12.0; // extract + sum + polish + AI

        let mut tb_x = sx;
        if !self.pinned {
            tb_x = tb_x.clamp(8.0, (wwf - tb_w - 8.0).max(8.0));
        }
        let mut tb_y = sy + sh + TOOLBAR_GAP;
        if !self.pinned && tb_y + TOOLBAR_H + 8.0 > whf {
            tb_y = (sy - TOOLBAR_H - TOOLBAR_GAP).max(8.0);
        }
        self.toolbar_rect = (tb_x, tb_y, tb_x + tb_w, tb_y + TOOLBAR_H);

        // Toolbar shadow + Optical Liquid Glass plate + crystal rim
        let tb_pbgra = ensure_optical_glass_slot(
            &mut bank.toolbar,
            &mut bank.crisp_scratch,
            &mut bank.blur_scratch_buf,
            &mut bank.blur_scratch,
            &self.glass,
            self.pinned,
            self.win_x,
            self.win_y,
            &self.dim_bgra,
            self.raw_w,
            self.raw_h,
            tb_x,
            tb_y,
            tb_w,
            TOOLBAR_H,
            12.0,
        );
        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
            left: tb_x - 2.0,
            top: tb_y + 2.0,
            right: tb_x + tb_w + 2.0,
            bottom: tb_y + TOOLBAR_H + 5.0,
            radius: 14.0,
            fill_argb: 0x5600_0000,
            border_argb: 0,
            border_width: 0.0,
        }));
        prims.push(OverlayPrimitive::Bitmap(OverlayBitmapLayer {
            pbgra: tb_pbgra,
            src_w: (tb_w.round() as i32).max(16) as u32,
            src_h: (TOOLBAR_H.round() as i32).max(16) as u32,
            src_rect: None,
            dst_left: tb_x,
            dst_top: tb_y,
            dst_right: tb_x + (tb_w.round() as i32).max(16) as f32,
            dst_bottom: tb_y + (TOOLBAR_H.round() as i32).max(16) as f32,
            opacity: 1.0,
        }));
        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
            left: tb_x,
            top: tb_y,
            right: tb_x + tb_w,
            bottom: tb_y + TOOLBAR_H,
            radius: 12.0,
            fill_argb: 0,
            border_argb: COL_TOOLBAR_BORDER,
            border_width: 1.0,
        }));

        let mut cx = tb_x + 10.0;
        let cy_mid = tb_y + TOOLBAR_H * 0.5;
        let bt_top = tb_y + 7.0;
        let bt_bot = tb_y + TOOLBAR_H - 7.0;

        let hovered = self.hovered_btn;
        let push_flat_btn = |hit_rects: &mut Vec<HitRect>,
                             prims: &mut Vec<OverlayPrimitive>,
                             cx: &mut f32,
                             id: BtnId,
                             w: f32,
                             label: &str,
                             color: u32,
                             bold: bool| {
            let hr = HitRect { id, left: *cx, top: bt_top, right: *cx + w, bottom: bt_bot };
            hit_rects.push(hr);
            if hovered == Some(id) {
                prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                    left: hr.left,
                    top: hr.top,
                    right: hr.right,
                    bottom: hr.bottom,
                    radius: 4.0,
                    fill_argb: COL_BTN_HOVER,
                    border_argb: 0,
                    border_width: 0.0,
                }));
            }
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: label.to_string(),
                left: hr.left,
                top: hr.top,
                right: hr.right,
                bottom: hr.bottom,
                font_size: 12.2,
                bold,
                color_argb: color,
                align: OverlayTextAlign::Center,
                valign_top: false,
                wrap: false,
                ellipsis: false,
            }));
            *cx += w;
        };

        let push_divider = |prims: &mut Vec<OverlayPrimitive>, cx: &mut f32| {
            *cx += 7.0;
            prims.push(OverlayPrimitive::Line(OverlayLine {
                x1: *cx,
                y1: cy_mid - 7.5,
                x2: *cx,
                y2: cy_mid + 7.5,
                color_argb: COL_DIVIDER,
                stroke_width: 1.0,
            }));
            *cx += 8.0;
        };

        push_flat_btn(&mut self.hit_rects, &mut prims, &mut cx, BtnId::SrcLang, src_w, &src_lbl, COL_TEXT_PRIMARY, false);
        cx += 2.0;
        push_flat_btn(&mut self.hit_rects, &mut prims, &mut cx, BtnId::SwapLang, 26.0, "⇄", COL_TEXT_PRIMARY, false);
        cx += 2.0;
        push_flat_btn(&mut self.hit_rects, &mut prims, &mut cx, BtnId::DstLang, dst_w, &dst_lbl, COL_TEXT_PRIMARY, false);
        push_divider(&mut prims, &mut cx);

        // Compare toggle ("对照 [○]")
        let cmp_hr = HitRect { id: BtnId::CompareToggle, left: cx, top: bt_top, right: cx + 66.0, bottom: bt_bot };
        self.hit_rects.push(cmp_hr);
        if self.hovered_btn == Some(BtnId::CompareToggle) {
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: cmp_hr.left,
                top: cmp_hr.top,
                right: cmp_hr.right,
                bottom: cmp_hr.bottom,
                radius: 4.0,
                fill_argb: COL_BTN_HOVER,
                border_argb: 0,
                border_width: 0.0,
            }));
        }
        prims.push(OverlayPrimitive::Text(OverlayRichText {
            text: "对照".to_string(),
            left: cmp_hr.left + 4.0,
            top: cmp_hr.top,
            right: cmp_hr.left + 34.0,
            bottom: cmp_hr.bottom,
            font_size: 12.2,
            bold: false,
            color_argb: COL_TEXT_PRIMARY,
            align: OverlayTextAlign::Leading,
            valign_top: false,
            wrap: false,
            ellipsis: false,
        }));
        let trk_l = cmp_hr.left + 35.0;
        let trk_t = cy_mid - 7.5;
        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
            left: trk_l,
            top: trk_t,
            right: trk_l + 27.0,
            bottom: trk_t + 15.0,
            radius: 7.5,
            fill_argb: if self.compare_enabled { COL_CORAL } else { 0 },
            border_argb: if self.compare_enabled { COL_CORAL } else { 0xFF7E_838D },
            border_width: 1.2,
        }));
        prims.push(OverlayPrimitive::Ellipse(OverlayEllipse {
            cx: if self.compare_enabled { trk_l + 19.5 } else { trk_l + 7.5 },
            cy: cy_mid,
            rx: 4.4,
            ry: 4.4,
            fill_argb: if self.compare_enabled { 0xFFFF_FFFF } else { 0 },
            border_argb: if self.compare_enabled { 0xFFFF_FFFF } else { 0xFFB8_BCC4 },
            border_width: 1.3,
        }));
        cx += 70.0;

        // Overlay / Original toggle ("译" / "原" with coral indicator dot)
        let ov_active = !self.compare_enabled && self.show_overlay_image;
        let ov_hr = HitRect { id: BtnId::OverlayToggle, left: cx, top: bt_top, right: cx + 30.0, bottom: bt_bot };
        self.hit_rects.push(ov_hr);
        if self.hovered_btn == Some(BtnId::OverlayToggle) {
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: ov_hr.left,
                top: ov_hr.top,
                right: ov_hr.right,
                bottom: ov_hr.bottom,
                radius: 4.0,
                fill_argb: COL_BTN_HOVER,
                border_argb: 0,
                border_width: 0.0,
            }));
        }
        prims.push(OverlayPrimitive::Text(OverlayRichText {
            text: if ov_active { "译" } else { "原" }.to_string(),
            left: ov_hr.left,
            top: ov_hr.top,
            right: ov_hr.right,
            bottom: ov_hr.bottom,
            font_size: 12.5,
            bold: ov_active,
            color_argb: if ov_active { 0xFFFF_FFFF } else { 0xFF8E_939E },
            align: OverlayTextAlign::Center,
            valign_top: false,
            wrap: false,
            ellipsis: false,
        }));
        if ov_active {
            prims.push(OverlayPrimitive::Ellipse(OverlayEllipse {
                cx: ov_hr.right - 5.5,
                cy: ov_hr.top + 5.5,
                rx: 2.5,
                ry: 2.5,
                fill_argb: COL_CORAL,
                border_argb: 0,
                border_width: 0.0,
            }));
        }
        cx += 34.0;

        push_flat_btn(&mut self.hit_rects, &mut prims, &mut cx, BtnId::CopyTrans, 34.0, "复制", COL_TEXT_PRIMARY, false);
        push_divider(&mut prims, &mut cx);

        push_flat_btn(&mut self.hit_rects, &mut prims, &mut cx, BtnId::OpenConsole, 34.0, "面板", COL_TEXT_PRIMARY, false);
        cx += 4.0;
        let pin_col = if self.pinned && self.pinned_topmost { COL_CORAL } else { COL_TEXT_PRIMARY };
        push_flat_btn(&mut self.hit_rects, &mut prims, &mut cx, BtnId::PinToggle, 34.0, "贴图", pin_col, self.pinned);
        cx += 4.0;
        push_flat_btn(&mut self.hit_rects, &mut prims, &mut cx, BtnId::Retranslate, 34.0, "重译", COL_TEXT_PRIMARY, false);
        cx += 4.0;
        push_flat_btn(&mut self.hit_rects, &mut prims, &mut cx, BtnId::Close, 28.0, "✕", COL_TEXT_PRIMARY, false);
        push_divider(&mut prims, &mut cx);

        // Coral-red action pills: [原▾|提取文本] [总结] [润色] [AI翻译]
        let pill_t = tb_y + 8.0;
        let pill_b = tb_y + TOOLBAR_H - 8.0;

        // Split pill: [原/译▾ | 提取文本]
        let ext_l = cx;
        let ext_r = cx + 92.0;
        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
            left: ext_l,
            top: pill_t,
            right: ext_r,
            bottom: pill_b,
            radius: 4.0,
            fill_argb: COL_CORAL,
            border_argb: 0,
            border_width: 0.0,
        }));
        let pref_hr = HitRect { id: BtnId::ExtractPrefix, left: ext_l, top: pill_t, right: ext_l + 28.0, bottom: pill_b };
        let main_hr = HitRect { id: BtnId::ExtractMain, left: ext_l + 29.0, top: pill_t, right: ext_r, bottom: pill_b };
        self.hit_rects.push(pref_hr);
        self.hit_rects.push(main_hr);
        if self.hovered_btn == Some(BtnId::ExtractPrefix) {
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: pref_hr.left, top: pref_hr.top, right: pref_hr.right, bottom: pref_hr.bottom,
                radius: 4.0, fill_argb: 0x26FF_FFFF, border_argb: 0, border_width: 0.0,
            }));
        }
        if self.hovered_btn == Some(BtnId::ExtractMain) {
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: main_hr.left, top: main_hr.top, right: main_hr.right, bottom: main_hr.bottom,
                radius: 4.0, fill_argb: 0x26FF_FFFF, border_argb: 0, border_width: 0.0,
            }));
        }
        prims.push(OverlayPrimitive::Text(OverlayRichText {
            text: if self.extract_trans_mode { "译▾" } else { "原▾" }.to_string(),
            left: pref_hr.left, top: pref_hr.top, right: pref_hr.right, bottom: pref_hr.bottom,
            font_size: 11.2, bold: true, color_argb: 0xFFFF_FFFF,
            align: OverlayTextAlign::Center, valign_top: false, wrap: false, ellipsis: false,
        }));
        prims.push(OverlayPrimitive::Line(OverlayLine {
            x1: ext_l + 28.5, y1: cy_mid - 6.0, x2: ext_l + 28.5, y2: cy_mid + 6.0,
            color_argb: 0x55FF_FFFF, stroke_width: 1.0,
        }));
        prims.push(OverlayPrimitive::Text(OverlayRichText {
            text: "提取文本".to_string(),
            left: main_hr.left, top: main_hr.top, right: main_hr.right, bottom: main_hr.bottom,
            font_size: 11.8, bold: true, color_argb: 0xFFFF_FFFF,
            align: OverlayTextAlign::Center, valign_top: false, wrap: false, ellipsis: false,
        }));
        cx += 98.0;

        for (id, w, lbl) in [
            (BtnId::Summarize, 48.0, "总结"),
            (BtnId::Polish, 48.0, "润色"),
            (BtnId::AiPrecision, 58.0, "AI翻译"),
        ] {
            let hr = HitRect { id, left: cx, top: pill_t, right: cx + w, bottom: pill_b };
            self.hit_rects.push(hr);
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: hr.left,
                top: hr.top,
                right: hr.right,
                bottom: hr.bottom,
                radius: 4.0,
                fill_argb: if self.hovered_btn == Some(id) { COL_CORAL_HOVER } else { COL_CORAL },
                border_argb: 0,
                border_width: 0.0,
            }));
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: lbl.to_string(),
                left: hr.left,
                top: hr.top,
                right: hr.right,
                bottom: hr.bottom,
                font_size: 11.8,
                bold: true,
                color_argb: 0xFFFF_FFFF,
                align: OverlayTextAlign::Center,
                valign_top: false,
                wrap: false,
                ellipsis: false,
            }));
            cx += w + 6.0;
        }

        // 6. Floating AI / Extract Drawer below toolbar (Optical Liquid Glass)
        if self.drawer_mode != DrawerMode::None {
            let dw = tb_w.min(660.0);
            let dh = 168.0;
            let dl = tb_x;
            let mut dt = tb_y + TOOLBAR_H + 8.0;
            if !self.pinned && dt + dh + 8.0 > whf {
                dt = (tb_y - dh - 8.0).max(8.0);
            }
            self.drawer_rect = Some((dl, dt, dl + dw, dt + dh));

            let dr_pbgra = ensure_optical_glass_slot(
                &mut bank.drawer,
                &mut bank.crisp_scratch,
                &mut bank.blur_scratch_buf,
                &mut bank.blur_scratch,
                &self.glass,
                self.pinned,
                self.win_x,
                self.win_y,
                &self.dim_bgra,
                self.raw_w,
                self.raw_h,
                dl,
                dt,
                dw,
                dh,
                12.0,
            );
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: dl - 2.0,
                top: dt + 2.0,
                right: dl + dw + 2.0,
                bottom: dt + dh + 6.0,
                radius: 14.0,
                fill_argb: 0x4E00_0000,
                border_argb: 0,
                border_width: 0.0,
            }));
            prims.push(OverlayPrimitive::Bitmap(OverlayBitmapLayer {
                pbgra: dr_pbgra,
                src_w: (dw.round() as i32).max(16) as u32,
                src_h: (dh.round() as i32).max(16) as u32,
                src_rect: None,
                dst_left: dl,
                dst_top: dt,
                dst_right: dl + (dw.round() as i32).max(16) as f32,
                dst_bottom: dt + (dh.round() as i32).max(16) as f32,
                opacity: 1.0,
            }));
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: dl,
                top: dt,
                right: dl + dw,
                bottom: dt + dh,
                radius: 12.0,
                fill_argb: 0,
                border_argb: COL_TOOLBAR_BORDER,
                border_width: 1.0,
            }));
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: self.drawer_title.clone(),
                left: dl + 12.0,
                top: dt + 4.0,
                right: dl + dw - 108.0,
                bottom: dt + 30.0,
                font_size: 12.0,
                bold: true,
                color_argb: if self.drawer_mode == DrawerMode::Error { COL_CORAL } else { 0xFFF1_F5F9 },
                align: OverlayTextAlign::Leading,
                valign_top: false,
                wrap: false,
                ellipsis: true,
            }));

            let d_copy = HitRect { id: BtnId::DrawerCopy, left: dl + dw - 96.0, top: dt + 5.0, right: dl + dw - 34.0, bottom: dt + 27.0 };
            let d_close = HitRect { id: BtnId::DrawerClose, left: dl + dw - 30.0, top: dt + 5.0, right: dl + dw - 6.0, bottom: dt + 27.0 };
            self.hit_rects.push(d_copy);
            self.hit_rects.push(d_close);
            if self.hovered_btn == Some(BtnId::DrawerCopy) {
                prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                    left: d_copy.left, top: d_copy.top, right: d_copy.right, bottom: d_copy.bottom,
                    radius: 4.0, fill_argb: COL_BTN_HOVER, border_argb: 0, border_width: 0.0,
                }));
            }
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: "复制文本".to_string(),
                left: d_copy.left, top: d_copy.top, right: d_copy.right, bottom: d_copy.bottom,
                font_size: 11.5, bold: false, color_argb: COL_TEXT_PRIMARY,
                align: OverlayTextAlign::Center, valign_top: false, wrap: false, ellipsis: false,
            }));
            if self.hovered_btn == Some(BtnId::DrawerClose) {
                prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                    left: d_close.left, top: d_close.top, right: d_close.right, bottom: d_close.bottom,
                    radius: 4.0, fill_argb: COL_BTN_HOVER, border_argb: 0, border_width: 0.0,
                }));
            }
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: "✕".to_string(),
                left: d_close.left, top: d_close.top, right: d_close.right, bottom: d_close.bottom,
                font_size: 11.5, bold: false, color_argb: COL_TEXT_MUTED,
                align: OverlayTextAlign::Center, valign_top: false, wrap: false, ellipsis: false,
            }));
            prims.push(OverlayPrimitive::Line(OverlayLine {
                x1: dl + 1.0, y1: dt + 31.0, x2: dl + dw - 1.0, y2: dt + 31.0,
                color_argb: COL_DIVIDER, stroke_width: 1.0,
            }));

            let bl = dl + 12.0;
            let bt = dt + 38.0;
            let br = dl + dw - 12.0;
            let bb = dt + dh - 10.0;
            let (_, th) = measure_text_size(&self.drawer_text, 13.0, false, (br - bl).max(40.0), true);
            let max_sc = (th - (bb - bt)).max(0.0);
            self.drawer_scroll = self.drawer_scroll.clamp(0.0, max_sc);

            prims.push(OverlayPrimitive::PushClip { left: bl, top: bt, right: br, bottom: bb });
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: self.drawer_text.clone(),
                left: bl,
                top: bt - self.drawer_scroll,
                right: br,
                bottom: bt - self.drawer_scroll + th.max(bb - bt) + 24.0,
                font_size: 13.0,
                bold: false,
                color_argb: 0xFFEC_EFF4,
                align: OverlayTextAlign::Leading,
                valign_top: true,
                wrap: true,
                ellipsis: false,
            }));
            prims.push(OverlayPrimitive::PopClip);
        }

        // 7. Dark Dropdown Language / Extract Menu (topmost layer!)
        if self.open_menu != OpenMenu::None {
            let (anchor_btn, items, active_code): (BtnId, Vec<(String, String)>, String) = match self.open_menu {
                OpenMenu::SourceLang => (
                    BtnId::SrcLang,
                    SOURCE_LANGUAGES.iter().map(|(c, l)| (c.to_string(), l.to_string())).collect(),
                    self.source_lang.clone(),
                ),
                OpenMenu::TargetLang => (
                    BtnId::DstLang,
                    TARGET_LANGUAGES.iter().map(|(c, l)| (c.to_string(), l.to_string())).collect(),
                    self.target_lang.clone(),
                ),
                OpenMenu::ExtractMode => (
                    BtnId::ExtractPrefix,
                    vec![
                        ("orig".to_string(), "提取原文 (OCR)".to_string()),
                        ("trans".to_string(), "提取译文".to_string()),
                    ],
                    if self.extract_trans_mode { "trans".into() } else { "orig".into() },
                ),
                OpenMenu::None => unreachable!(),
            };
            let anchor_x = self
                .hit_rects
                .iter()
                .find(|h| h.id == anchor_btn)
                .map(|h| h.left)
                .unwrap_or(tb_x);
            let mw = 148.0f32;
            let row_h = 26.0f32;
            let mh = items.len() as f32 * row_h + 10.0;
            let ml = anchor_x.clamp(8.0, (wwf - mw - 8.0).max(8.0));
            let mut mt = tb_y + TOOLBAR_H + 5.0;
            if !self.pinned && mt + mh + 8.0 > whf {
                mt = (tb_y - mh - 5.0).max(8.0);
            }
            self.menu_rect = Some((ml, mt, ml + mw, mt + mh));
            self.menu_items = items.clone();

            let menu_pbgra = ensure_optical_glass_slot(
                &mut bank.menu,
                &mut bank.crisp_scratch,
                &mut bank.blur_scratch_buf,
                &mut bank.blur_scratch,
                &self.glass,
                self.pinned,
                self.win_x,
                self.win_y,
                &self.dim_bgra,
                self.raw_w,
                self.raw_h,
                ml,
                mt,
                mw,
                mh,
                10.0,
            );
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: ml - 2.0,
                top: mt + 2.0,
                right: ml + mw + 2.0,
                bottom: mt + mh + 5.0,
                radius: 12.0,
                fill_argb: 0x5200_0000,
                border_argb: 0,
                border_width: 0.0,
            }));
            prims.push(OverlayPrimitive::Bitmap(OverlayBitmapLayer {
                pbgra: menu_pbgra,
                src_w: (mw.round() as i32).max(16) as u32,
                src_h: (mh.round() as i32).max(16) as u32,
                src_rect: None,
                dst_left: ml,
                dst_top: mt,
                dst_right: ml + (mw.round() as i32).max(16) as f32,
                dst_bottom: mt + (mh.round() as i32).max(16) as f32,
                opacity: 1.0,
            }));
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: ml,
                top: mt,
                right: ml + mw,
                bottom: mt + mh,
                radius: 10.0,
                fill_argb: 0,
                border_argb: COL_TOOLBAR_BORDER,
                border_width: 1.0,
            }));
            for (idx, (code, label)) in items.iter().enumerate() {
                let ry = mt + 5.0 + idx as f32 * row_h;
                let is_sel = code.eq_ignore_ascii_case(&active_code);
                if self.hovered_menu_idx == Some(idx) {
                    prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                        left: ml + 4.0,
                        top: ry,
                        right: ml + mw - 4.0,
                        bottom: ry + row_h,
                        radius: 6.0,
                        fill_argb: COL_BTN_HOVER,
                        border_argb: 0,
                        border_width: 0.0,
                    }));
                }
                if is_sel {
                    prims.push(OverlayPrimitive::Text(OverlayRichText {
                        text: "✓".to_string(),
                        left: ml + 10.0,
                        top: ry,
                        right: ml + 26.0,
                        bottom: ry + row_h,
                        font_size: 11.5,
                        bold: true,
                        color_argb: COL_CORAL,
                        align: OverlayTextAlign::Leading,
                        valign_top: false,
                        wrap: false,
                        ellipsis: false,
                    }));
                }
                prims.push(OverlayPrimitive::Text(OverlayRichText {
                    text: label.clone(),
                    left: ml + 28.0,
                    top: ry,
                    right: ml + mw - 10.0,
                    bottom: ry + row_h,
                    font_size: 12.0,
                    bold: is_sel,
                    color_argb: if is_sel { 0xFFFF_FFFF } else { 0xFFDC_E0E6 },
                    align: OverlayTextAlign::Leading,
                    valign_top: false,
                    wrap: false,
                    ellipsis: true,
                }));
            }
        }

        // 8. Floating Toast Pill (Optical Liquid Glass)
        if !self.toast_text.is_empty() {
            let tw = (measure_text_size(&self.toast_text, 12.0, true, 300.0, false).0 + 28.0).clamp(96.0, 280.0);
            let tl = (sx + sw * 0.5 - tw * 0.5).clamp(8.0, (wwf - tw - 8.0).max(8.0));
            let tt = (sy + 10.0).max(8.0);
            let toast_pbgra = ensure_optical_glass_slot(
                &mut bank.toast,
                &mut bank.crisp_scratch,
                &mut bank.blur_scratch_buf,
                &mut bank.blur_scratch,
                &self.glass,
                self.pinned,
                self.win_x,
                self.win_y,
                &self.dim_bgra,
                self.raw_w,
                self.raw_h,
                tl,
                tt,
                tw,
                28.0,
                14.0,
            );
            prims.push(OverlayPrimitive::Bitmap(OverlayBitmapLayer {
                pbgra: toast_pbgra,
                src_w: (tw.round() as i32).max(16) as u32,
                src_h: 28,
                src_rect: None,
                dst_left: tl,
                dst_top: tt,
                dst_right: tl + (tw.round() as i32).max(16) as f32,
                dst_bottom: tt + 28.0,
                opacity: 1.0,
            }));
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: tl,
                top: tt,
                right: tl + tw,
                bottom: tt + 28.0,
                radius: 14.0,
                fill_argb: 0,
                border_argb: 0x55FF_FFFF,
                border_width: 1.0,
            }));
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: self.toast_text.clone(),
                left: tl,
                top: tt,
                right: tl + tw,
                bottom: tt + 28.0,
                font_size: 12.0,
                bold: true,
                color_argb: 0xFFFF_FFFF,
                align: OverlayTextAlign::Center,
                valign_top: false,
                wrap: false,
                ellipsis: false,
            }));
        }

        let _ = self.glass.dcomp_present_primitives(self.dcomp_host, ww, wh, 0.0, &prims);
    }
}
