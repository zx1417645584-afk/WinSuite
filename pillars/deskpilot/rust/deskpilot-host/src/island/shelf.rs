//! Dynamic Island File Shelf (`island/shelf.rs`):
//! - Zero-copy file staging tray (stores path references only, max 32 items, normalized dedup)
//! - Inbound OLE Drag & Drop (`OleInitialize` + `RegisterDragDrop` + COM `IDropTarget` for `CF_HDROP`)
//! - Outbound OLE Drag & Drop (`DoDragDrop` + COM `IDataObject` + `IEnumFORMATETC` + `IDropSource`)
//! - Drag-active anti-collapse guard (`is_drag_active`) protecting against focus-switch collapse
//! - Direct2D/DirectWrite Liquid Glass UI cards, per-item `×` remove, "拖出全部" / "清空" pills,
//!   and Collapsed Island glowing count badge.

use std::cell::Cell;
use std::collections::HashSet;
use std::mem::ManuallyDrop;
use std::path::Path;
use std::ptr::null_mut;
use std::time::{Duration, Instant};

use deskpilot_glass::{
    OverlayEllipse, OverlayPrimitive, OverlayRichText, OverlayRoundedRect, OverlayTextAlign,
    PrismaticRimParams,
};
use windows::Win32::Foundation::{
    DATA_S_SAMEFORMATETC, DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS,
    DV_E_FORMATETC, DV_E_TYMED, E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, HGLOBAL,
    HWND as WinHwnd, OLE_E_ADVISENOTSUPPORTED, POINTL, S_FALSE, S_OK,
};
use windows::Win32::System::Com::{
    DATADIR_GET, DVASPECT_CONTENT, FORMATETC, IAdviseSink, IDataObject, IDataObject_Impl,
    IEnumFORMATETC, IEnumFORMATETC_Impl, IEnumSTATDATA, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL,
};
use windows::Win32::System::Ole::{
    DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_NONE, DoDragDrop, IDropSource,
    IDropSource_Impl, IDropTarget, IDropTarget_Impl, OleInitialize, OleUninitialize,
    RegisterDragDrop, ReleaseStgMedium, RevokeDragDrop,
};
use windows::Win32::System::SystemServices::{MK_LBUTTON, MK_RBUTTON, MODIFIERKEYS_FLAGS};
use windows::core::{BOOL, Error, HRESULT, Ref, Result as WinResult, implement};
use windows_sys::Win32::Foundation::{GlobalFree, HWND};
use windows_sys::Win32::System::Memory::{
    GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalUnlock,
};
use windows_sys::Win32::UI::Shell::{DragQueryFileW, HDROP};

use crate::clipboard::build_cf_hdrop_bytes;
use crate::glass::{
    DESKTOP_TEXT_MUTED, DESKTOP_TEXT_PRIMARY, DESKTOP_TEXT_SECONDARY, push_desktop_glass_text,
    resolve_concentric_inner_radius_px,
};

pub const SHELF_MAX_ITEMS: usize = 32;
pub const SHELF_DRAG_THRESHOLD_DIP: f32 = 4.0;
const CF_HDROP_ID: u16 = 15;
const DROP_FEEDBACK_DURATION: Duration = Duration::from_millis(1800);

thread_local! {
    static SHELF_INBOUND_HOVER_ACTIVE: Cell<bool> = const { Cell::new(false) };
    static SHELF_OUTBOUND_DRAG_DEPTH: Cell<u32> = const { Cell::new(0) };
}

/// Returns `true` whenever either an inbound OLE drag is hovering over the Island OR an outbound
/// `DoDragDrop` modal loop is running on the UI thread (safe to query even during re-entrant
/// `WM_TIMER` / `WM_ACTIVATE` while `DoDragDrop` pumps the message loop).
#[inline]
pub fn is_global_drag_active() -> bool {
    SHELF_INBOUND_HOVER_ACTIVE.with(Cell::get) || is_outbound_drag_active()
}

#[inline]
pub fn is_outbound_drag_active() -> bool {
    SHELF_OUTBOUND_DRAG_DEPTH.with(Cell::get) > 0
}

#[inline]
pub(super) fn set_inbound_hover_global(active: bool) {
    SHELF_INBOUND_HOVER_ACTIVE.with(|c| c.set(active));
}

struct OutboundDragGuard;

impl OutboundDragGuard {
    fn enter() -> Self {
        SHELF_OUTBOUND_DRAG_DEPTH.with(|c| c.set(c.get().saturating_add(1)));
        Self
    }
}

impl Drop for OutboundDragGuard {
    fn drop(&mut self) {
        SHELF_OUTBOUND_DRAG_DEPTH.with(|c| c.set(c.get().saturating_sub(1)));
    }
}

/// Normalizes a Windows file/folder path for case-insensitive deduplication.
pub fn normalize_shelf_path(raw: &str) -> String {
    let mut s = raw.trim().replace('/', "\\");
    while s.len() > 3 && s.ends_with('\\') {
        s.pop();
    }
    s.to_lowercase()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShelfItem {
    pub path: String,
    pub display_name: String,
    pub ext: String,
    pub is_dir: bool,
    pub size_bytes: u64,
}

impl ShelfItem {
    /// Creates a zero-copy path reference item. Reads lightweight filesystem metadata when the
    /// path exists locally, and falls back gracefully for virtual/test paths.
    pub fn from_path(raw_path: &str) -> Option<Self> {
        let trimmed = raw_path.trim();
        if trimmed.is_empty() {
            return None;
        }
        let path_ref = Path::new(trimmed);
        let display_name = path_ref
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(trimmed)
            .to_string();

        let (is_dir, size_bytes) = match std::fs::metadata(path_ref) {
            Ok(meta) => {
                if meta.is_dir() {
                    (true, 0)
                } else {
                    (false, meta.len())
                }
            }
            Err(_) => {
                let trailing_sep = trimmed.ends_with('\\') || trimmed.ends_with('/');
                (trailing_sep, 0)
            }
        };

        let ext = if is_dir {
            String::new()
        } else {
            path_ref
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.trim().to_ascii_lowercase())
                .unwrap_or_default()
        };

        Some(Self {
            path: trimmed.to_string(),
            display_name,
            ext,
            is_dir,
            size_bytes,
        })
    }

    pub fn accent_argb(&self) -> u32 {
        if self.is_dir {
            return 0xFFF5_9E0B; // Warm Amber
        }
        match self.ext.as_str() {
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg" | "ico" | "heic" | "avif" => {
                0xFFF4_72B6 // Rose Pink
            }
            "mp4" | "mkv" | "mov" | "avi" | "webm" | "mp3" | "flac" | "wav" | "m4a" | "ogg" => {
                0xFFA7_8BFA // Soft Violet
            }
            "zip" | "7z" | "rar" | "tar" | "gz" | "xz" | "zst" => 0xFFFB_923C, // Orange
            "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "txt" | "md" | "csv" => {
                0xFF38_BDF8 // Sky Cyan
            }
            "rs" | "ts" | "tsx" | "js" | "jsx" | "py" | "c" | "cpp" | "h" | "hpp" | "cs"
            | "go" | "java" | "json" | "toml" | "yaml" | "yml" | "html" | "css" | "ps1" | "sh" => {
                0xFF34_D399 // Emerald
            }
            "exe" | "msi" | "lnk" | "bat" | "cmd" => 0xFF22_D3EE, // Electric Cyan
            _ => 0xFF94_A3B8,                                      // Cool Ice Slate
        }
    }

    pub fn ext_badge(&self) -> String {
        if self.is_dir {
            return "DIR".to_string();
        }
        if self.ext.is_empty() {
            return "FILE".to_string();
        }
        let upper = self.ext.to_ascii_uppercase();
        if upper.chars().count() > 5 {
            upper.chars().take(5).collect()
        } else {
            upper
        }
    }

    pub fn size_label(&self) -> String {
        if self.is_dir {
            return "文件夹".to_string();
        }
        let b = self.size_bytes;
        if b < 1024 {
            format!("{} B", b)
        } else if b < 1024 * 1024 {
            format!("{:.1} KB", b as f64 / 1024.0)
        } else if b < 1024 * 1024 * 1024 {
            format!("{:.1} MB", b as f64 / (1024.0 * 1024.0))
        } else {
            format!("{:.2} GB", b as f64 / (1024.0 * 1024.0 * 1024.0))
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShelfDragKind {
    Single(usize),
    All,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShelfDragCandidate {
    pub start_x: f32,
    pub start_y: f32,
    pub kind: ShelfDragKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShelfHitTarget {
    Collapse,
    DragAll,
    Clear,
    ScrollLeft,
    ScrollRight,
    Card(usize),
    CardRemove(usize),
    None,
}

#[derive(Debug, Clone, Default)]
pub struct ShelfState {
    pub items: Vec<ShelfItem>,
    pub scroll_offset: usize,
    pub inbound_drag_hover: bool,
    pub outbound_drag_active: bool,
    pub drop_feedback_until: Option<Instant>,
    pub last_drop_added: usize,
    pub last_feedback_label: Option<String>,
    pub drag_candidate: Option<ShelfDragCandidate>,
}

impl ShelfState {
    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// True while either inbound OLE drag hovers over the Island or outbound `DoDragDrop` is active.
    pub fn is_drag_active(&self) -> bool {
        self.inbound_drag_hover || self.outbound_drag_active
    }

    #[allow(dead_code)]
    pub fn add_item(&mut self, item: ShelfItem) -> bool {
        if self.items.len() >= SHELF_MAX_ITEMS {
            return false;
        }
        let norm = normalize_shelf_path(&item.path);
        if norm.is_empty() {
            return false;
        }
        if self
            .items
            .iter()
            .any(|existing| normalize_shelf_path(&existing.path) == norm)
        {
            return false;
        }
        self.items.push(item);
        true
    }

    /// Adds a batch of file/folder paths without copying any bytes on disk.
    /// Deduplicates by normalized lowercase path and enforces `SHELF_MAX_ITEMS` (32).
    pub fn add_paths(&mut self, paths: &[String]) -> usize {
        if self.items.len() >= SHELF_MAX_ITEMS || paths.is_empty() {
            return 0;
        }
        let mut seen: HashSet<String> = self
            .items
            .iter()
            .map(|i| normalize_shelf_path(&i.path))
            .collect();
        let mut added = 0usize;
        for raw in paths {
            if self.items.len() >= SHELF_MAX_ITEMS {
                break;
            }
            let norm = normalize_shelf_path(raw);
            if norm.is_empty() || !seen.insert(norm) {
                continue;
            }
            if let Some(item) = ShelfItem::from_path(raw) {
                self.items.push(item);
                added += 1;
            }
        }
        added
    }

    pub fn remove_at(&mut self, index: usize) -> Option<ShelfItem> {
        if index >= self.items.len() {
            return None;
        }
        let removed = self.items.remove(index);
        self.drag_candidate = None;
        if self.scroll_offset >= self.items.len() {
            self.scroll_offset = self.items.len().saturating_sub(1);
        }
        Some(removed)
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.scroll_offset = 0;
        self.drag_candidate = None;
    }

    pub fn all_paths(&self) -> Vec<String> {
        self.items.iter().map(|i| i.path.clone()).collect()
    }

    pub fn mark_drop_feedback(&mut self, added: usize, now: Instant) {
        self.last_drop_added = added;
        self.last_feedback_label = Some(if added > 0 {
            format!("已暂存 +{} 项", added)
        } else if self.items.len() >= SHELF_MAX_ITEMS {
            format!("已达上限 {} 项", SHELF_MAX_ITEMS)
        } else {
            "文件已在暂存架中".to_string()
        });
        self.drop_feedback_until = Some(now + DROP_FEEDBACK_DURATION);
    }

    pub fn mark_custom_feedback(&mut self, label: impl Into<String>, now: Instant) {
        self.last_drop_added = 0;
        self.last_feedback_label = Some(label.into());
        self.drop_feedback_until = Some(now + DROP_FEEDBACK_DURATION);
    }

    pub fn clear_feedback(&mut self) {
        self.drop_feedback_until = None;
        self.last_feedback_label = None;
        self.last_drop_added = 0;
    }

    pub fn is_drop_feedback_active(&self, now: Instant) -> bool {
        self.drop_feedback_until.is_some_and(|until| now < until)
    }

    pub fn clamp_scroll(&mut self, visible_slots: usize) {
        let max_off = self.items.len().saturating_sub(visible_slots.max(1));
        if self.scroll_offset > max_off {
            self.scroll_offset = max_off;
        }
    }

    pub fn scroll_by(&mut self, step: isize, visible_slots: usize) -> bool {
        let max_off = self.items.len().saturating_sub(visible_slots.max(1));
        let next = if step < 0 {
            self.scroll_offset.saturating_sub((-step) as usize)
        } else {
            self.scroll_offset.saturating_add(step as usize).min(max_off)
        };
        if next != self.scroll_offset {
            self.scroll_offset = next;
            true
        } else {
            false
        }
    }
}

/// Pure anti-collapse helper: returns `true` when auto-collapse MUST be suppressed because
/// either inbound hover or outbound `DoDragDrop` is active.
#[inline]
pub fn should_block_auto_collapse(shelf: &ShelfState, global_drag_active: bool) -> bool {
    shelf.is_drag_active() || global_drag_active
}

// --- Pure CF_HDROP Round-Trip Parser & Win32 Extractor ---

/// Parses a Win32 `CF_HDROP` payload (20-byte `DROPFILES` header + UTF-16LE double-NUL list)
/// back into path strings. Pairs 1:1 with `crate::clipboard::build_cf_hdrop_bytes`.
#[allow(dead_code)]
pub fn parse_cf_hdrop_bytes(bytes: &[u8]) -> Option<Vec<String>> {
    if bytes.len() < 22 {
        return None;
    }
    let p_files = u32::from_le_bytes(bytes[0..4].try_into().ok()?) as usize;
    let f_wide = u32::from_le_bytes(bytes[16..20].try_into().ok()?);
    if p_files < 20 || p_files >= bytes.len() || f_wide == 0 {
        return None;
    }
    let payload = &bytes[p_files..];
    if payload.len() < 2 {
        return None;
    }
    let units: Vec<u16> = payload
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let mut paths = Vec::new();
    let mut start = 0usize;
    while start < units.len() {
        if units[start] == 0 {
            break;
        }
        let end = units[start..]
            .iter()
            .position(|&u| u == 0)
            .map(|rel| start + rel)
            .unwrap_or(units.len());
        if end > start {
            paths.push(String::from_utf16_lossy(&units[start..end]));
        }
        start = end.saturating_add(1);
    }
    if paths.is_empty() { None } else { Some(paths) }
}

unsafe fn extract_paths_from_hdrop(hdrop: HDROP) -> Vec<String> {
    if hdrop.is_null() {
        return Vec::new();
    }
    let count = unsafe { DragQueryFileW(hdrop, u32::MAX, null_mut(), 0) }.min(SHELF_MAX_ITEMS as u32 * 2);
    let mut paths = Vec::with_capacity(count as usize);
    for i in 0..count {
        let len = unsafe { DragQueryFileW(hdrop, i, null_mut(), 0) };
        if len > 0 && len < 4096 {
            let mut buf = vec![0u16; len as usize + 1];
            let got = unsafe { DragQueryFileW(hdrop, i, buf.as_mut_ptr(), buf.len() as u32) };
            if got > 0 {
                paths.push(String::from_utf16_lossy(&buf[..got as usize]));
            }
        }
    }
    paths
}

// --- COM / OLE Registration, Inbound IDropTarget, Outbound IDataObject + IDropSource ---

#[inline]
fn hdrop_formatetc() -> FORMATETC {
    FORMATETC {
        cfFormat: CF_HDROP_ID,
        ptd: null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    }
}

#[inline]
fn is_hdrop_format(fmt: &FORMATETC) -> Result<(), HRESULT> {
    if fmt.cfFormat != CF_HDROP_ID {
        return Err(DV_E_FORMATETC);
    }
    if (fmt.dwAspect & DVASPECT_CONTENT.0) == 0 {
        return Err(DV_E_FORMATETC);
    }
    if fmt.lindex != -1 && fmt.lindex != 0 {
        return Err(DV_E_FORMATETC);
    }
    if (fmt.tymed & TYMED_HGLOBAL.0 as u32) == 0 {
        return Err(DV_E_TYMED);
    }
    Ok(())
}

#[inline]
fn pick_inbound_drop_effect(allowed: DROPEFFECT) -> DROPEFFECT {
    if (allowed & DROPEFFECT_COPY) != DROPEFFECT_NONE {
        DROPEFFECT_COPY
    } else if (allowed & DROPEFFECT_LINK) != DROPEFFECT_NONE {
        DROPEFFECT_LINK
    } else {
        allowed
    }
}

fn query_data_object_has_hdrop(data_obj: &IDataObject) -> bool {
    let fmt = hdrop_formatetc();
    let hr = unsafe { data_obj.QueryGetData(&fmt) };
    hr == S_OK
}

#[implement(IDropTarget)]
struct IslandDropTarget {
    accepts_hdrop: Cell<bool>,
}

impl IslandDropTarget {
    fn new() -> Self {
        Self {
            accepts_hdrop: Cell::new(false),
        }
    }
}

impl IDropTarget_Impl for IslandDropTarget_Impl {
    fn DragEnter(
        &self,
        pdataobj: Ref<IDataObject>,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        _pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> WinResult<()> {
        let allowed = if pdweffect.is_null() {
            DROPEFFECT_NONE
        } else {
            unsafe { *pdweffect }
        };
        if is_outbound_drag_active() {
            self.accepts_hdrop.set(false);
            if !pdweffect.is_null() {
                unsafe { *pdweffect = DROPEFFECT_NONE };
            }
            return Ok(());
        }
        let has_files = pdataobj.as_ref().is_some_and(query_data_object_has_hdrop);
        self.accepts_hdrop.set(has_files);
        if !pdweffect.is_null() {
            unsafe {
                *pdweffect = if has_files {
                    pick_inbound_drop_effect(allowed)
                } else {
                    DROPEFFECT_NONE
                };
            }
        }
        if has_files {
            set_inbound_hover_global(true);
            super::handle_shelf_drag_enter();
        }
        Ok(())
    }

    fn DragOver(
        &self,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        _pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> WinResult<()> {
        if !pdweffect.is_null() {
            let allowed = unsafe { *pdweffect };
            unsafe {
                *pdweffect = if self.accepts_hdrop.get() && !is_outbound_drag_active() {
                    pick_inbound_drop_effect(allowed)
                } else {
                    DROPEFFECT_NONE
                };
            }
        }
        Ok(())
    }

    fn DragLeave(&self) -> WinResult<()> {
        let was_active = self.accepts_hdrop.replace(false);
        set_inbound_hover_global(false);
        if was_active {
            super::handle_shelf_drag_leave();
        }
        Ok(())
    }

    fn Drop(
        &self,
        pdataobj: Ref<IDataObject>,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        _pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> WinResult<()> {
        self.accepts_hdrop.set(false);
        set_inbound_hover_global(false);
        let allowed = if pdweffect.is_null() {
            DROPEFFECT_NONE
        } else {
            unsafe { *pdweffect }
        };
        if is_outbound_drag_active() {
            if !pdweffect.is_null() {
                unsafe { *pdweffect = DROPEFFECT_NONE };
            }
            return Ok(());
        }
        let mut extracted = Vec::new();
        if let Some(data_obj) = pdataobj.as_ref() {
            let fmt = hdrop_formatetc();
            if let Ok(mut medium) = unsafe { data_obj.GetData(&fmt) } {
                if medium.tymed == TYMED_HGLOBAL.0 as u32 {
                    let hglobal = unsafe { medium.u.hGlobal };
                    if !hglobal.is_invalid() {
                        extracted = unsafe { extract_paths_from_hdrop(hglobal.0 as HDROP) };
                    }
                }
                unsafe { ReleaseStgMedium(&mut medium) };
            }
        }
        if !extracted.is_empty() {
            if !pdweffect.is_null() {
                unsafe { *pdweffect = pick_inbound_drop_effect(allowed) };
            }
            super::handle_shelf_drop(extracted);
        } else {
            if !pdweffect.is_null() {
                unsafe { *pdweffect = DROPEFFECT_NONE };
            }
            super::handle_shelf_drag_leave();
        }
        Ok(())
    }
}

/// RAII handle pairing `OleInitialize` + `RegisterDragDrop` with `RevokeDragDrop` + `OleUninitialize`.
/// MUST be dropped BEFORE `DestroyWindow(hwnd)`.
pub(super) struct ShelfOleRegistration {
    hwnd: HWND,
    ole_inited: bool,
    registered: bool,
}

impl ShelfOleRegistration {
    pub(super) fn register(hwnd: HWND) -> Self {
        if hwnd.is_null() {
            return Self {
                hwnd,
                ole_inited: false,
                registered: false,
            };
        }
        let ole_inited = unsafe { OleInitialize(None) }.is_ok();
        let registered = if ole_inited {
            let target: IDropTarget = IslandDropTarget::new().into();
            unsafe { RegisterDragDrop(WinHwnd(hwnd), &target) }.is_ok()
        } else {
            false
        };
        Self {
            hwnd,
            ole_inited,
            registered,
        }
    }
}

impl Drop for ShelfOleRegistration {
    fn drop(&mut self) {
        set_inbound_hover_global(false);
        if self.registered && !self.hwnd.is_null() {
            let _ = unsafe { RevokeDragDrop(WinHwnd(self.hwnd)) };
            self.registered = false;
        }
        if self.ole_inited {
            unsafe { OleUninitialize() };
            self.ole_inited = false;
        }
    }
}

#[implement(IEnumFORMATETC)]
struct ShelfEnumFormatEtc {
    formats: Vec<FORMATETC>,
    index: Cell<usize>,
}

impl ShelfEnumFormatEtc {
    fn new(formats: Vec<FORMATETC>, start_index: usize) -> Self {
        Self {
            formats,
            index: Cell::new(start_index),
        }
    }
}

impl IEnumFORMATETC_Impl for ShelfEnumFormatEtc_Impl {
    fn Next(&self, celt: u32, rgelt: *mut FORMATETC, pceltfetched: *mut u32) -> HRESULT {
        if rgelt.is_null() || (celt > 1 && pceltfetched.is_null()) {
            return E_INVALIDARG;
        }
        let mut fetched = 0u32;
        let mut cur = self.index.get();
        while fetched < celt && cur < self.formats.len() {
            unsafe {
                *rgelt.add(fetched as usize) = self.formats[cur];
            }
            cur += 1;
            fetched += 1;
        }
        self.index.set(cur);
        if !pceltfetched.is_null() {
            unsafe { *pceltfetched = fetched };
        }
        if fetched == celt { S_OK } else { S_FALSE }
    }

    fn Skip(&self, celt: u32) -> WinResult<()> {
        let next = self.index.get().saturating_add(celt as usize);
        if next <= self.formats.len() {
            self.index.set(next);
            Ok(())
        } else {
            self.index.set(self.formats.len());
            Err(Error::from(S_FALSE))
        }
    }

    fn Reset(&self) -> WinResult<()> {
        self.index.set(0);
        Ok(())
    }

    fn Clone(&self) -> WinResult<IEnumFORMATETC> {
        Ok(ShelfEnumFormatEtc::new(self.formats.clone(), self.index.get()).into())
    }
}

#[implement(IDataObject)]
struct ShelfDataObject {
    hdrop_bytes: Vec<u8>,
}

impl ShelfDataObject {
    fn from_paths(paths: &[String]) -> Option<Self> {
        let hdrop_bytes = build_cf_hdrop_bytes(paths)?;
        Some(Self { hdrop_bytes })
    }
}

impl IDataObject_Impl for ShelfDataObject_Impl {
    fn GetData(&self, pformatetcin: *const FORMATETC) -> WinResult<STGMEDIUM> {
        if pformatetcin.is_null() {
            return Err(Error::from(E_INVALIDARG));
        }
        let fmt = unsafe { &*pformatetcin };
        if let Err(hr) = is_hdrop_format(fmt) {
            return Err(Error::from(hr));
        }
        let hmem = unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, self.hdrop_bytes.len()) };
        if hmem.is_null() {
            return Err(Error::from(E_OUTOFMEMORY));
        }
        let ptr = unsafe { GlobalLock(hmem) as *mut u8 };
        if ptr.is_null() {
            unsafe { GlobalFree(hmem) };
            return Err(Error::from(E_OUTOFMEMORY));
        }
        unsafe {
            core::ptr::copy_nonoverlapping(self.hdrop_bytes.as_ptr(), ptr, self.hdrop_bytes.len());
            GlobalUnlock(hmem);
        }
        Ok(STGMEDIUM {
            tymed: TYMED_HGLOBAL.0 as u32,
            u: STGMEDIUM_0 {
                hGlobal: HGLOBAL(hmem),
            },
            pUnkForRelease: ManuallyDrop::new(None),
        })
    }

    fn GetDataHere(&self, _pformatetc: *const FORMATETC, _pmedium: *mut STGMEDIUM) -> WinResult<()> {
        Err(Error::from(E_NOTIMPL))
    }

    fn QueryGetData(&self, pformatetc: *const FORMATETC) -> HRESULT {
        if pformatetc.is_null() {
            return E_INVALIDARG;
        }
        match is_hdrop_format(unsafe { &*pformatetc }) {
            Ok(()) => S_OK,
            Err(hr) => hr,
        }
    }

    fn GetCanonicalFormatEtc(
        &self,
        pformatectin: *const FORMATETC,
        pformatetcout: *mut FORMATETC,
    ) -> HRESULT {
        if pformatetcout.is_null() {
            return E_INVALIDARG;
        }
        if !pformatectin.is_null() {
            unsafe {
                *pformatetcout = *pformatectin;
                (*pformatetcout).ptd = null_mut();
            }
        }
        DATA_S_SAMEFORMATETC
    }

    fn SetData(
        &self,
        _pformatetc: *const FORMATETC,
        _pmedium: *const STGMEDIUM,
        _frelease: BOOL,
    ) -> WinResult<()> {
        Err(Error::from(E_NOTIMPL))
    }

    fn EnumFormatEtc(&self, dwdirection: u32) -> WinResult<IEnumFORMATETC> {
        if dwdirection == DATADIR_GET.0 as u32 {
            Ok(ShelfEnumFormatEtc::new(vec![hdrop_formatetc()], 0).into())
        } else {
            Err(Error::from(E_NOTIMPL))
        }
    }

    fn DAdvise(
        &self,
        _pformatetc: *const FORMATETC,
        _advf: u32,
        _padvsink: Ref<IAdviseSink>,
    ) -> WinResult<u32> {
        Err(Error::from(OLE_E_ADVISENOTSUPPORTED))
    }

    fn DUnadvise(&self, _dwconnection: u32) -> WinResult<()> {
        Err(Error::from(OLE_E_ADVISENOTSUPPORTED))
    }

    fn EnumDAdvise(&self) -> WinResult<IEnumSTATDATA> {
        Err(Error::from(OLE_E_ADVISENOTSUPPORTED))
    }
}

#[implement(IDropSource)]
struct ShelfDropSource;

impl IDropSource_Impl for ShelfDropSource_Impl {
    fn QueryContinueDrag(
        &self,
        fescapepressed: BOOL,
        grfkeystate: MODIFIERKEYS_FLAGS,
    ) -> HRESULT {
        if fescapepressed.as_bool() || (grfkeystate & MK_RBUTTON).0 != 0 {
            return DRAGDROP_S_CANCEL;
        }
        if (grfkeystate & MK_LBUTTON).0 == 0 {
            return DRAGDROP_S_DROP;
        }
        S_OK
    }

    fn GiveFeedback(&self, _dweffect: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

/// Runs a synchronous OLE `DoDragDrop` session packing `paths` as `CF_HDROP`.
/// MUST be invoked on the OLE-initialized UI thread WITHOUT holding a `RefCell` borrow on
/// `ACTIVE_ISLAND`, because `DoDragDrop` runs a nested Win32 modal message loop.
pub(super) fn start_outbound_drag(paths: &[String]) -> (bool, u32) {
    let Some(data_impl) = ShelfDataObject::from_paths(paths) else {
        return (false, 0);
    };
    let _guard = OutboundDragGuard::enter();
    let data_obj: IDataObject = data_impl.into();
    let drop_src: IDropSource = ShelfDropSource.into();
    let mut effect = DROPEFFECT_NONE;
    let hr = unsafe { DoDragDrop(&data_obj, &drop_src, DROPEFFECT_COPY | DROPEFFECT_LINK, &mut effect) };
    (hr == DRAGDROP_S_DROP && effect != DROPEFFECT_NONE, effect.0)
}

// --- Pure Layout, Hit-Testing & Liquid-Glass Rendering ---

#[derive(Debug, Clone, Copy)]
pub struct RectF {
    pub l: f32,
    pub t: f32,
    pub r: f32,
    pub b: f32,
}

impl RectF {
    #[inline]
    pub fn contains(self, x: f32, y: f32) -> bool {
        x >= self.l && x <= self.r && y >= self.t && y <= self.b
    }

    #[inline]
    pub fn w(self) -> f32 {
        (self.r - self.l).max(0.0)
    }

    #[inline]
    pub fn h(self) -> f32 {
        (self.b - self.t).max(0.0)
    }
}

#[derive(Debug, Clone)]
pub struct ShelfCardSlot {
    pub item_index: usize,
    pub card_rect: RectF,
    pub remove_rect: RectF,
}

#[derive(Debug, Clone)]
pub struct ShelfLayout {
    pub pad_x: f32,
    pub pad_y: f32,
    pub header_top: f32,
    pub header_bottom: f32,
    pub collapse_rect: RectF,
    pub clear_rect: RectF,
    pub drag_all_rect: RectF,
    pub tray_rect: RectF,
    pub scroll_left_rect: Option<RectF>,
    pub scroll_right_rect: Option<RectF>,
    pub visible_slots: usize,
    pub cards: Vec<ShelfCardSlot>,
}

pub fn compute_shelf_layout(
    w: f32,
    h: f32,
    dpi: f32,
    item_count: usize,
    scroll_offset: usize,
) -> ShelfLayout {
    let pad_x = 16.0 * dpi;
    let pad_y = 12.0 * dpi;
    let header_h = 24.0 * dpi;
    let header_top = pad_y;
    let header_bottom = header_top + header_h;

    let collapse_sz = 22.0 * dpi;
    let collapse_rect = RectF {
        l: (w - pad_x - collapse_sz).max(pad_x),
        t: header_top + (header_h - collapse_sz) * 0.5,
        r: (w - pad_x).max(pad_x + collapse_sz),
        b: header_top + (header_h + collapse_sz) * 0.5,
    };

    let clear_w = 48.0 * dpi;
    let btn_gap = 6.0 * dpi;
    let clear_rect = RectF {
        l: (collapse_rect.l - btn_gap - clear_w).max(pad_x),
        t: header_top + 1.0 * dpi,
        r: (collapse_rect.l - btn_gap).max(pad_x),
        b: header_bottom - 1.0 * dpi,
    };

    let drag_all_w = 78.0 * dpi;
    let drag_all_rect = RectF {
        l: (clear_rect.l - btn_gap - drag_all_w).max(pad_x),
        t: header_top + 1.0 * dpi,
        r: (clear_rect.l - btn_gap).max(pad_x),
        b: header_bottom - 1.0 * dpi,
    };

    let tray_rect = RectF {
        l: pad_x,
        t: header_bottom + 10.0 * dpi,
        r: (w - pad_x).max(pad_x + 40.0 * dpi),
        b: (h - pad_y).max(header_bottom + 54.0 * dpi),
    };

    let tray_pad_x = 10.0 * dpi;
    let tray_pad_y = 9.0 * dpi;
    let card_gap = 8.0 * dpi;
    let inner_w = (tray_rect.w() - tray_pad_x * 2.0).max(80.0 * dpi);
    let min_card_w = 122.0 * dpi;
    let visible_slots = (((inner_w + card_gap) / (min_card_w + card_gap)).floor() as usize).clamp(1, 5);

    let needs_scroll = item_count > visible_slots;
    let arrow_w = if needs_scroll { 18.0 * dpi } else { 0.0 };
    let arrow_gap = if needs_scroll { 4.0 * dpi } else { 0.0 };
    let strip_l = tray_rect.l + tray_pad_x + arrow_w + arrow_gap;
    let strip_r = (tray_rect.r - tray_pad_x - arrow_w - arrow_gap).max(strip_l + 60.0 * dpi);
    let strip_w = (strip_r - strip_l).max(60.0 * dpi);
    let card_w = ((strip_w - card_gap * (visible_slots.saturating_sub(1) as f32))
        / (visible_slots as f32))
        .max(60.0 * dpi);
    let card_t = tray_rect.t + tray_pad_y;
    let card_b = (tray_rect.b - tray_pad_y).max(card_t + 36.0 * dpi);

    let max_scroll = item_count.saturating_sub(visible_slots);
    let start = scroll_offset.min(max_scroll);
    let end = (start + visible_slots).min(item_count);

    let scroll_left_rect = if needs_scroll && start > 0 {
        Some(RectF {
            l: tray_rect.l + 4.0 * dpi,
            t: card_t + (card_b - card_t) * 0.5 - 14.0 * dpi,
            r: tray_rect.l + 4.0 * dpi + arrow_w,
            b: card_t + (card_b - card_t) * 0.5 + 14.0 * dpi,
        })
    } else {
        None
    };

    let scroll_right_rect = if needs_scroll && end < item_count {
        Some(RectF {
            l: tray_rect.r - 4.0 * dpi - arrow_w,
            t: card_t + (card_b - card_t) * 0.5 - 14.0 * dpi,
            r: tray_rect.r - 4.0 * dpi,
            b: card_t + (card_b - card_t) * 0.5 + 14.0 * dpi,
        })
    } else {
        None
    };

    let rm_sz = 17.0 * dpi;
    let mut cards = Vec::with_capacity(end.saturating_sub(start));
    for (slot_idx, item_index) in (start..end).enumerate() {
        let cl = strip_l + (slot_idx as f32) * (card_w + card_gap);
        let cr = cl + card_w;
        let card_rect = RectF {
            l: cl,
            t: card_t,
            r: cr,
            b: card_b,
        };
        let remove_rect = RectF {
            l: (cr - rm_sz - 5.0 * dpi).max(cl),
            t: card_t + 5.0 * dpi,
            r: cr - 5.0 * dpi,
            b: card_t + 5.0 * dpi + rm_sz,
        };
        cards.push(ShelfCardSlot {
            item_index,
            card_rect,
            remove_rect,
        });
    }

    ShelfLayout {
        pad_x,
        pad_y,
        header_top,
        header_bottom,
        collapse_rect,
        clear_rect,
        drag_all_rect,
        tray_rect,
        scroll_left_rect,
        scroll_right_rect,
        visible_slots,
        cards,
    }
}

pub fn hit_test_shelf_point(
    px: f32,
    py: f32,
    w: f32,
    h: f32,
    dpi: f32,
    shelf: &ShelfState,
) -> ShelfHitTarget {
    if w <= 0.0 || h <= 0.0 {
        return ShelfHitTarget::None;
    }
    let lay = compute_shelf_layout(w, h, dpi, shelf.len(), shelf.scroll_offset);
    if lay.collapse_rect.contains(px, py) {
        return ShelfHitTarget::Collapse;
    }
    if !shelf.is_empty() {
        if lay.clear_rect.contains(px, py) {
            return ShelfHitTarget::Clear;
        }
        if lay.drag_all_rect.contains(px, py) {
            return ShelfHitTarget::DragAll;
        }
    }
    if lay.scroll_left_rect.is_some_and(|r| r.contains(px, py)) {
        return ShelfHitTarget::ScrollLeft;
    }
    if lay.scroll_right_rect.is_some_and(|r| r.contains(px, py)) {
        return ShelfHitTarget::ScrollRight;
    }
    for slot in &lay.cards {
        if slot.remove_rect.contains(px, py) {
            return ShelfHitTarget::CardRemove(slot.item_index);
        }
        if slot.card_rect.contains(px, py) {
            return ShelfHitTarget::Card(slot.item_index);
        }
    }
    ShelfHitTarget::None
}

/// Computes the glowing count badge pill rect on the Collapsed Island when `shelf_count > 0`.
pub fn collapsed_shelf_badge_rect(fw: f32, fh: f32, dpi: f32, shelf_count: usize) -> Option<RectF> {
    if shelf_count == 0 || fw <= 0.0 || fh <= 0.0 {
        return None;
    }
    let badge_w = if shelf_count >= 10 {
        44.0 * dpi
    } else {
        38.0 * dpi
    };
    let badge_h = 20.0 * dpi;
    let right = (fw - 72.0 * dpi).max(80.0 * dpi);
    let left = (right - badge_w).max(36.0 * dpi);
    let top = (fh - badge_h) * 0.5;
    Some(RectF {
        l: left,
        t: top,
        r: right,
        b: top + badge_h,
    })
}

pub fn hit_test_collapsed_shelf_badge(
    px: f32,
    py: f32,
    fw: f32,
    fh: f32,
    dpi: f32,
    shelf_count: usize,
    shelf_enabled: bool,
) -> bool {
    if !shelf_enabled {
        return false;
    }
    collapsed_shelf_badge_rect(fw, fh, dpi, shelf_count).is_some_and(|r| r.contains(px, py))
}

/// Emits the subtle glowing count pill badge on the Collapsed Island and returns the adjusted
/// right boundary for the collapsed track/brand text so the two never overlap.
pub fn append_collapsed_shelf_badge<'a>(
    prims: &mut Vec<OverlayPrimitive<'a>>,
    fw: f32,
    fh: f32,
    dpi: f32,
    shelf_count: usize,
) -> f32 {
    let default_right = (fw - 72.0 * dpi).max(40.0);
    let Some(rect) = collapsed_shelf_badge_rect(fw, fh, dpi, shelf_count) else {
        return default_right;
    };
    let r = rect.h() * 0.5;
    // Soft outer cyan halo + crisp glass pill
    prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
        left: rect.l - 1.5 * dpi,
        top: rect.t - 1.5 * dpi,
        right: rect.r + 1.5 * dpi,
        bottom: rect.b + 1.5 * dpi,
        radius: r + 1.5 * dpi,
        fill_argb: 0x2638_BDF8,
        border_argb: 0,
        border_width: 0.0,
    }));
    prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
        left: rect.l,
        top: rect.t,
        right: rect.r,
        bottom: rect.b,
        radius: r,
        fill_argb: 0x4E38_BDF8,
        border_argb: 0xB47D_D3FC,
        border_width: (1.0 * dpi).max(1.0),
    }));
    push_desktop_glass_text(
        prims,
        OverlayRichText {
            text: format!("📎{}", shelf_count),
            left: rect.l,
            top: rect.t,
            right: rect.r,
            bottom: rect.b,
            font_size: 10.2 * dpi,
            bold: true,
            color_argb: 0xFFFF_FFFF,
            align: OverlayTextAlign::Center,
            valign_top: false,
            wrap: false,
            ellipsis: false,
        },
        dpi,
    );
    (rect.l - 6.0 * dpi).max(40.0)
}

/// Elevates the trailing `PrismaticRimParams` during active inbound drag hover or drop confirmation.
#[inline]
pub fn resolve_shelf_prismatic_rim(
    base_rim: PrismaticRimParams,
    shelf: &ShelfState,
    now: Instant,
) -> PrismaticRimParams {
    let mut rim = base_rim;
    if shelf.inbound_drag_hover {
        rim.intensity = rim.intensity.max(0.95);
        rim.hover_boost = 0.85;
    } else if shelf.is_drop_feedback_active(now) {
        rim.intensity = rim.intensity.max(0.82);
        rim.hover_boost = 0.45;
    }
    rim
}

#[inline]
fn resolve_pill_style(
    hovered: bool,
    pressed: bool,
    accent: bool,
    danger: bool,
) -> (u32, u32, f32) {
    if accent {
        if pressed {
            (0x7438_BDF8, 0xD8BA_E6FD, 1.15)
        } else if hovered {
            (0x5A38_BDF8, 0xB87D_D3FC, 1.10)
        } else {
            (0x3C38_BDF8, 0x867D_D3FC, 0.95)
        }
    } else if danger {
        if pressed {
            (0x64EF_4444, 0xC8FC_A5A5, 1.10)
        } else if hovered {
            (0x4AEF_4444, 0x98FC_A5A5, 1.05)
        } else {
            (0x24FF_FFFF, 0x46FF_FFFF, 0.85)
        }
    } else if pressed {
        (0x48A8_E6FF, 0x98E0_F2FE, 1.05)
    } else if hovered {
        (0x3EFF_FFFF, 0x88FF_FFFF, 1.05)
    } else {
        (0x24FF_FFFF, 0x46FF_FFFF, 0.85)
    }
}

/// Emits all Direct2D/DirectWrite Liquid-Glass primitives for `IslandMode::Shelf`.
pub fn render_shelf_primitives<'a>(
    prims: &mut Vec<OverlayPrimitive<'a>>,
    fw: f32,
    fh: f32,
    outer_radius: f32,
    dpi: f32,
    shelf: &ShelfState,
    hover_target: Option<ShelfHitTarget>,
    pressed_target: Option<ShelfHitTarget>,
    now: Instant,
) {
    let lay = compute_shelf_layout(fw, fh, dpi, shelf.len(), shelf.scroll_offset);
    let btn_rad = resolve_concentric_inner_radius_px(
        outer_radius,
        lay.pad_y,
        lay.collapse_rect.w(),
        lay.collapse_rect.h(),
    );
    let tray_rad = resolve_concentric_inner_radius_px(
        outer_radius,
        lay.pad_x * 0.75,
        lay.tray_rect.w(),
        lay.tray_rect.h(),
    );

    // ---- Header Bar ----
    let dot_r = 4.0 * dpi;
    let dot_cx = lay.pad_x + dot_r + 1.0 * dpi;
    let dot_cy = (lay.header_top + lay.header_bottom) * 0.5;
    let dot_color = if shelf.inbound_drag_hover {
        0xFF38_BDF8
    } else if shelf.is_drop_feedback_active(now) {
        0xFF34_D399
    } else if !shelf.is_empty() {
        0xFF60_A5FA
    } else {
        0x99CB_D5E1
    };
    prims.push(OverlayPrimitive::Ellipse(OverlayEllipse {
        cx: dot_cx,
        cy: dot_cy,
        rx: dot_r,
        ry: dot_r,
        fill_argb: dot_color,
        border_argb: 0x55FF_FFFF,
        border_width: 0.8 * dpi,
    }));

    let title_l = dot_cx + dot_r + 8.0 * dpi;
    push_desktop_glass_text(
        prims,
        OverlayRichText {
            text: "文件中转站".to_string(),
            left: title_l,
            top: lay.header_top,
            right: title_l + 78.0 * dpi,
            bottom: lay.header_bottom,
            font_size: 12.2 * dpi,
            bold: true,
            color_argb: DESKTOP_TEXT_PRIMARY,
            align: OverlayTextAlign::Leading,
            valign_top: false,
            wrap: false,
            ellipsis: false,
        },
        dpi,
    );

    // Count pill + optional live feedback status
    let count_l = title_l + 74.0 * dpi;
    let count_w = 46.0 * dpi;
    let count_h = 18.0 * dpi;
    let count_t = (lay.header_top + lay.header_bottom - count_h) * 0.5;
    prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
        left: count_l,
        top: count_t,
        right: count_l + count_w,
        bottom: count_t + count_h,
        radius: count_h * 0.5,
        fill_argb: if shelf.is_empty() {
            0x1EFF_FFFF
        } else {
            0x3638_BDF8
        },
        border_argb: if shelf.is_empty() {
            0x38FF_FFFF
        } else {
            0x767D_D3FC
        },
        border_width: 0.85 * dpi,
    }));
    push_desktop_glass_text(
        prims,
        OverlayRichText {
            text: format!("{}/{}", shelf.len(), SHELF_MAX_ITEMS),
            left: count_l,
            top: count_t,
            right: count_l + count_w,
            bottom: count_t + count_h,
            font_size: 9.8 * dpi,
            bold: true,
            color_argb: DESKTOP_TEXT_PRIMARY,
            align: OverlayTextAlign::Center,
            valign_top: false,
            wrap: false,
            ellipsis: false,
        },
        dpi,
    );

    let status_l = count_l + count_w + 8.0 * dpi;
    let status_r = (lay.drag_all_rect.l - 8.0 * dpi).max(status_l);
    if status_r > status_l + 24.0 * dpi {
        let (status_text, status_color) = if shelf.inbound_drag_hover {
            ("松手即可暂存文件".to_string(), 0xFF7D_D3FC)
        } else if shelf.is_drop_feedback_active(now) {
            (
                shelf
                    .last_feedback_label
                    .clone()
                    .unwrap_or_else(|| "已暂存".to_string()),
                0xFF6E_E7B7,
            )
        } else if shelf.outbound_drag_active {
            ("正在拖出文件...".to_string(), 0xFF7D_D3FC)
        } else {
            (String::new(), DESKTOP_TEXT_SECONDARY)
        };
        if !status_text.is_empty() {
            push_desktop_glass_text(
                prims,
                OverlayRichText {
                    text: status_text,
                    left: status_l,
                    top: lay.header_top,
                    right: status_r,
                    bottom: lay.header_bottom,
                    font_size: 10.4 * dpi,
                    bold: true,
                    color_argb: status_color,
                    align: OverlayTextAlign::Leading,
                    valign_top: false,
                    wrap: false,
                    ellipsis: true,
                },
                dpi,
            );
        }
    }

    // Header Action Pills: "拖出全部" & "清空" (when non-empty)
    if !shelf.is_empty() {
        let drag_hovered = hover_target == Some(ShelfHitTarget::DragAll);
        let drag_pressed = pressed_target == Some(ShelfHitTarget::DragAll);
        let (df, db, dbw) = resolve_pill_style(drag_hovered, drag_pressed, true, false);
        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
            left: lay.drag_all_rect.l,
            top: lay.drag_all_rect.t,
            right: lay.drag_all_rect.r,
            bottom: lay.drag_all_rect.b,
            radius: lay.drag_all_rect.h() * 0.5,
            fill_argb: df,
            border_argb: db,
            border_width: dbw,
        }));
        push_desktop_glass_text(
            prims,
            OverlayRichText {
                text: "↗ 拖出全部".to_string(),
                left: lay.drag_all_rect.l,
                top: lay.drag_all_rect.t,
                right: lay.drag_all_rect.r,
                bottom: lay.drag_all_rect.b,
                font_size: 10.4 * dpi,
                bold: true,
                color_argb: 0xFFFF_FFFF,
                align: OverlayTextAlign::Center,
                valign_top: false,
                wrap: false,
                ellipsis: false,
            },
            dpi,
        );

        let clr_hovered = hover_target == Some(ShelfHitTarget::Clear);
        let clr_pressed = pressed_target == Some(ShelfHitTarget::Clear);
        let (cf, cb, cbw) = resolve_pill_style(clr_hovered, clr_pressed, false, true);
        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
            left: lay.clear_rect.l,
            top: lay.clear_rect.t,
            right: lay.clear_rect.r,
            bottom: lay.clear_rect.b,
            radius: lay.clear_rect.h() * 0.5,
            fill_argb: cf,
            border_argb: cb,
            border_width: cbw,
        }));
        push_desktop_glass_text(
            prims,
            OverlayRichText {
                text: "清空".to_string(),
                left: lay.clear_rect.l,
                top: lay.clear_rect.t,
                right: lay.clear_rect.r,
                bottom: lay.clear_rect.b,
                font_size: 10.4 * dpi,
                bold: true,
                color_argb: DESKTOP_TEXT_PRIMARY,
                align: OverlayTextAlign::Center,
                valign_top: false,
                wrap: false,
                ellipsis: false,
            },
            dpi,
        );
    }

    // Collapse Button `▴`
    let col_hovered = hover_target == Some(ShelfHitTarget::Collapse);
    let col_pressed = pressed_target == Some(ShelfHitTarget::Collapse);
    let (col_f, col_b, col_bw) = resolve_pill_style(col_hovered, col_pressed, false, false);
    prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
        left: lay.collapse_rect.l,
        top: lay.collapse_rect.t,
        right: lay.collapse_rect.r,
        bottom: lay.collapse_rect.b,
        radius: btn_rad,
        fill_argb: col_f,
        border_argb: col_b,
        border_width: col_bw,
    }));
    push_desktop_glass_text(
        prims,
        OverlayRichText {
            text: "▴".to_string(),
            left: lay.collapse_rect.l,
            top: lay.collapse_rect.t,
            right: lay.collapse_rect.r,
            bottom: lay.collapse_rect.b,
            font_size: 11.0 * dpi,
            bold: true,
            color_argb: DESKTOP_TEXT_PRIMARY,
            align: OverlayTextAlign::Center,
            valign_top: false,
            wrap: false,
            ellipsis: false,
        },
        dpi,
    );

    // ---- Drop Tray Container ----
    let (tray_fill, tray_border, tray_bw) = if shelf.inbound_drag_hover {
        (0x3438_BDF8, 0xEC7D_D3FC, (1.8 * dpi).max(1.5))
    } else if shelf.is_drop_feedback_active(now) {
        (0x2834_D399, 0xB86E_E7B7, (1.4 * dpi).max(1.2))
    } else {
        (0x16FF_FFFF, 0x36FF_FFFF, (1.0 * dpi).max(1.0))
    };
    prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
        left: lay.tray_rect.l,
        top: lay.tray_rect.t,
        right: lay.tray_rect.r,
        bottom: lay.tray_rect.b,
        radius: tray_rad,
        fill_argb: tray_fill,
        border_argb: tray_border,
        border_width: tray_bw,
    }));

    if shelf.is_empty() {
        let mid_y = (lay.tray_rect.t + lay.tray_rect.b) * 0.5;
        push_desktop_glass_text(
            prims,
            OverlayRichText {
                text: if shelf.inbound_drag_hover {
                    "✦ 松开鼠标，将文件放入灵动岛中转站".to_string()
                } else {
                    "拖放文件或文件夹到此处暂存".to_string()
                },
                left: lay.tray_rect.l + 12.0 * dpi,
                top: mid_y - 22.0 * dpi,
                right: lay.tray_rect.r - 12.0 * dpi,
                bottom: mid_y + 2.0 * dpi,
                font_size: 12.4 * dpi,
                bold: true,
                color_argb: if shelf.inbound_drag_hover {
                    0xFFBA_E6FD
                } else {
                    DESKTOP_TEXT_PRIMARY
                },
                align: OverlayTextAlign::Center,
                valign_top: false,
                wrap: false,
                ellipsis: true,
            },
            dpi,
        );
        push_desktop_glass_text(
            prims,
            OverlayRichText {
                text: "零拷贝引用 · 支持跨应用拖出至微信 / 浏览器 / 桌面".to_string(),
                left: lay.tray_rect.l + 12.0 * dpi,
                top: mid_y + 2.0 * dpi,
                right: lay.tray_rect.r - 12.0 * dpi,
                bottom: mid_y + 22.0 * dpi,
                font_size: 10.2 * dpi,
                bold: false,
                color_argb: DESKTOP_TEXT_MUTED,
                align: OverlayTextAlign::Center,
                valign_top: false,
                wrap: false,
                ellipsis: true,
            },
            dpi,
        );
        return;
    }

    // ---- Scroll Arrows (when > visible_slots) ----
    for (opt_rect, glyph, target) in [
        (lay.scroll_left_rect, "‹", ShelfHitTarget::ScrollLeft),
        (lay.scroll_right_rect, "›", ShelfHitTarget::ScrollRight),
    ] {
        if let Some(sr) = opt_rect {
            let hov = hover_target == Some(target);
            let prs = pressed_target == Some(target);
            let (sf, sb, sbw) = resolve_pill_style(hov, prs, false, false);
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: sr.l,
                top: sr.t,
                right: sr.r,
                bottom: sr.b,
                radius: 6.0 * dpi,
                fill_argb: sf,
                border_argb: sb,
                border_width: sbw,
            }));
            push_desktop_glass_text(
                prims,
                OverlayRichText {
                    text: glyph.to_string(),
                    left: sr.l,
                    top: sr.t,
                    right: sr.r,
                    bottom: sr.b,
                    font_size: 13.0 * dpi,
                    bold: true,
                    color_argb: DESKTOP_TEXT_PRIMARY,
                    align: OverlayTextAlign::Center,
                    valign_top: false,
                    wrap: false,
                    ellipsis: false,
                },
                dpi,
            );
        }
    }

    // ---- File Cards ----
    for slot in &lay.cards {
        let Some(item) = shelf.items.get(slot.item_index) else {
            continue;
        };
        let cr = slot.card_rect;
        let rr = slot.remove_rect;
        let card_rad = resolve_concentric_inner_radius_px(tray_rad, 8.0 * dpi, cr.w(), cr.h());
        let card_hovered = hover_target == Some(ShelfHitTarget::Card(slot.item_index))
            || hover_target == Some(ShelfHitTarget::CardRemove(slot.item_index));
        let card_pressed = pressed_target == Some(ShelfHitTarget::Card(slot.item_index));
        let (card_fill, card_border, card_bw) =
            resolve_pill_style(card_hovered, card_pressed, false, false);

        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
            left: cr.l,
            top: cr.t,
            right: cr.r,
            bottom: cr.b,
            radius: card_rad,
            fill_argb: card_fill,
            border_argb: card_border,
            border_width: card_bw,
        }));

        // File-type accent dot + extension pill
        let accent = item.accent_argb();
        let dot_r = 3.6 * dpi;
        let dot_cx = cr.l + 11.0 * dpi;
        let dot_cy = cr.t + 13.5 * dpi;
        prims.push(OverlayPrimitive::Ellipse(OverlayEllipse {
            cx: dot_cx,
            cy: dot_cy,
            rx: dot_r,
            ry: dot_r,
            fill_argb: accent,
            border_argb: 0x44FF_FFFF,
            border_width: 0.7 * dpi,
        }));

        let badge_l = dot_cx + dot_r + 5.0 * dpi;
        let badge_r = (rr.l - 4.0 * dpi).max(badge_l + 20.0 * dpi);
        let badge_t = cr.t + 6.0 * dpi;
        let badge_b = cr.t + 21.0 * dpi;
        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
            left: badge_l,
            top: badge_t,
            right: (badge_l + 38.0 * dpi).min(badge_r),
            bottom: badge_b,
            radius: 5.0 * dpi,
            fill_argb: (accent & 0x00FF_FFFF) | 0x3400_0000,
            border_argb: (accent & 0x00FF_FFFF) | 0x7A00_0000,
            border_width: 0.75 * dpi,
        }));
        push_desktop_glass_text(
            prims,
            OverlayRichText {
                text: item.ext_badge(),
                left: badge_l,
                top: badge_t,
                right: (badge_l + 38.0 * dpi).min(badge_r),
                bottom: badge_b,
                font_size: 8.6 * dpi,
                bold: true,
                color_argb: DESKTOP_TEXT_PRIMARY,
                align: OverlayTextAlign::Center,
                valign_top: false,
                wrap: false,
                ellipsis: false,
            },
            dpi,
        );

        // Per-item `×` remove button
        let rm_hovered = hover_target == Some(ShelfHitTarget::CardRemove(slot.item_index));
        let rm_pressed = pressed_target == Some(ShelfHitTarget::CardRemove(slot.item_index));
        let (rm_fill, rm_border, rm_bw) = if rm_pressed {
            (0x78EF_4444, 0xD8FC_A5A5, 1.0)
        } else if rm_hovered {
            (0x5AEF_4444, 0xA8FC_A5A5, 0.95)
        } else if card_hovered {
            (0x28FF_FFFF, 0x52FF_FFFF, 0.8)
        } else {
            (0x14FF_FFFF, 0x2AFF_FFFF, 0.7)
        };
        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
            left: rr.l,
            top: rr.t,
            right: rr.r,
            bottom: rr.b,
            radius: rr.h() * 0.5,
            fill_argb: rm_fill,
            border_argb: rm_border,
            border_width: rm_bw,
        }));
        push_desktop_glass_text(
            prims,
            OverlayRichText {
                text: "×".to_string(),
                left: rr.l,
                top: rr.t - 0.5 * dpi,
                right: rr.r,
                bottom: rr.b,
                font_size: 11.2 * dpi,
                bold: true,
                color_argb: if rm_hovered || rm_pressed {
                    0xFFFF_FFFF
                } else {
                    DESKTOP_TEXT_SECONDARY
                },
                align: OverlayTextAlign::Center,
                valign_top: false,
                wrap: false,
                ellipsis: false,
            },
            dpi,
        );

        // File display name
        push_desktop_glass_text(
            prims,
            OverlayRichText {
                text: item.display_name.clone(),
                left: cr.l + 9.0 * dpi,
                top: cr.t + 28.0 * dpi,
                right: cr.r - 8.0 * dpi,
                bottom: cr.t + 50.0 * dpi,
                font_size: 11.0 * dpi,
                bold: true,
                color_argb: DESKTOP_TEXT_PRIMARY,
                align: OverlayTextAlign::Leading,
                valign_top: false,
                wrap: false,
                ellipsis: true,
            },
            dpi,
        );

        // Bottom metadata row: file size + subtle drag cue on hover
        let sub_text = if card_hovered && !rm_hovered {
            format!("{} · 拖动", item.size_label())
        } else {
            item.size_label()
        };
        push_desktop_glass_text(
            prims,
            OverlayRichText {
                text: sub_text,
                left: cr.l + 9.0 * dpi,
                top: cr.b - 22.0 * dpi,
                right: cr.r - 8.0 * dpi,
                bottom: cr.b - 5.0 * dpi,
                font_size: 9.6 * dpi,
                bold: false,
                color_argb: if card_hovered && !rm_hovered {
                    0xFFBA_E6FD
                } else {
                    DESKTOP_TEXT_MUTED
                },
                align: OverlayTextAlign::Leading,
                valign_top: false,
                wrap: false,
                ellipsis: true,
            },
            dpi,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shelf_dedup_case_and_slash_normalization() {
        let mut shelf = ShelfState::default();
        let added1 = shelf.add_paths(&[
            "C:\\Users\\Demo\\Report.PDF".to_string(),
            "c:/users/demo/report.pdf".to_string(),
            "  C:\\Users\\Demo\\Notes.txt  ".to_string(),
            "C:\\Users\\Demo\\Folder\\".to_string(),
            "c:\\users\\demo\\folder".to_string(),
        ]);
        assert_eq!(added1, 3);
        assert_eq!(shelf.len(), 3);
        assert_eq!(shelf.items[0].display_name, "Report.PDF");
        assert_eq!(shelf.items[0].ext, "pdf");
        assert_eq!(shelf.items[1].display_name, "Notes.txt");

        // Re-adding existing paths in a second batch adds 0
        let added2 = shelf.add_paths(&["C:/USERS/DEMO/REPORT.PDF".to_string()]);
        assert_eq!(added2, 0);
        assert_eq!(shelf.len(), 3);
    }

    #[test]
    fn shelf_enforces_max_capacity_32() {
        let mut shelf = ShelfState::default();
        let paths: Vec<String> = (0..45)
            .map(|i| format!("D:\\Staging\\file_{:02}.png", i))
            .collect();
        let added = shelf.add_paths(&paths);
        assert_eq!(added, SHELF_MAX_ITEMS);
        assert_eq!(shelf.len(), SHELF_MAX_ITEMS);

        // Adding another distinct file is rejected while full
        assert!(!shelf.add_item(ShelfItem::from_path("D:\\Staging\\extra.zip").unwrap()));
        assert_eq!(shelf.len(), SHELF_MAX_ITEMS);

        // Removing one frees space for exactly one more
        let removed = shelf.remove_at(0).unwrap();
        assert_eq!(removed.display_name, "file_00.png");
        assert_eq!(shelf.len(), SHELF_MAX_ITEMS - 1);
        assert!(shelf.add_item(ShelfItem::from_path("D:\\Staging\\extra.zip").unwrap()));
        assert_eq!(shelf.len(), SHELF_MAX_ITEMS);
    }

    #[test]
    fn shelf_remove_and_clear_update_scroll_and_items() {
        let mut shelf = ShelfState::default();
        let paths: Vec<String> = (0..8).map(|i| format!("C:\\Work\\doc_{}.md", i)).collect();
        assert_eq!(shelf.add_paths(&paths), 8);
        assert!(shelf.scroll_by(3, 4));
        assert_eq!(shelf.scroll_offset, 3);

        assert!(shelf.remove_at(2).is_some());
        assert_eq!(shelf.len(), 7);
        assert!(shelf.remove_at(99).is_none());

        shelf.clear();
        assert!(shelf.is_empty());
        assert_eq!(shelf.scroll_offset, 0);
        assert!(shelf.all_paths().is_empty());
    }

    #[test]
    fn shelf_cf_hdrop_round_trip_ascii_and_cjk_paths() {
        let input = vec![
            "C:\\Users\\Administrator\\Desktop\\项目文档.pdf".to_string(),
            "D:\\Media\\screenshot_01.png".to_string(),
            "E:\\中文目录\\代码仓库".to_string(),
        ];
        let bytes = build_cf_hdrop_bytes(&input).expect("CF_HDROP bytes must build");
        // Verify DROPFILES header: pFiles=20, fWide=1
        assert_eq!(u32::from_le_bytes(bytes[0..4].try_into().unwrap()), 20);
        assert_eq!(u32::from_le_bytes(bytes[16..20].try_into().unwrap()), 1);
        // Verify double NUL terminator
        assert_eq!(&bytes[bytes.len() - 4..], &[0, 0, 0, 0]);

        let decoded = parse_cf_hdrop_bytes(&bytes).expect("CF_HDROP must decode cleanly");
        assert_eq!(decoded, input);
    }

    #[test]
    fn shelf_drag_active_blocks_auto_collapse_guard() {
        let mut shelf = ShelfState::default();
        assert!(!shelf.is_drag_active());
        assert!(!should_block_auto_collapse(&shelf, false));

        // Inbound hover blocks auto-collapse
        shelf.inbound_drag_hover = true;
        assert!(shelf.is_drag_active());
        assert!(should_block_auto_collapse(&shelf, false));
        shelf.inbound_drag_hover = false;

        // Outbound DoDragDrop blocks auto-collapse
        shelf.outbound_drag_active = true;
        assert!(shelf.is_drag_active());
        assert!(should_block_auto_collapse(&shelf, false));
        shelf.outbound_drag_active = false;

        // Thread-local global drag guard blocks auto-collapse even when struct isn't borrowed
        assert!(should_block_auto_collapse(&shelf, true));
        {
            let _g = OutboundDragGuard::enter();
            assert!(is_outbound_drag_active());
            assert!(is_global_drag_active());
        }
        assert!(!is_outbound_drag_active());
        assert!(!is_global_drag_active());
    }

    #[test]
    fn shelf_hit_test_cards_remove_buttons_and_header_pills() {
        let mut shelf = ShelfState::default();
        shelf.add_paths(&[
            "C:\\Files\\alpha.rs".to_string(),
            "C:\\Files\\beta.png".to_string(),
        ]);
        let (w, h, dpi) = (600.0, 164.0, 1.0);
        let lay = compute_shelf_layout(w, h, dpi, shelf.len(), shelf.scroll_offset);
        assert_eq!(lay.cards.len(), 2);

        // Collapse button
        assert_eq!(
            hit_test_shelf_point(
                (lay.collapse_rect.l + lay.collapse_rect.r) * 0.5,
                (lay.collapse_rect.t + lay.collapse_rect.b) * 0.5,
                w,
                h,
                dpi,
                &shelf,
            ),
            ShelfHitTarget::Collapse
        );
        // Drag-all button
        assert_eq!(
            hit_test_shelf_point(
                (lay.drag_all_rect.l + lay.drag_all_rect.r) * 0.5,
                (lay.drag_all_rect.t + lay.drag_all_rect.b) * 0.5,
                w,
                h,
                dpi,
                &shelf,
            ),
            ShelfHitTarget::DragAll
        );
        // Clear button
        assert_eq!(
            hit_test_shelf_point(
                (lay.clear_rect.l + lay.clear_rect.r) * 0.5,
                (lay.clear_rect.t + lay.clear_rect.b) * 0.5,
                w,
                h,
                dpi,
                &shelf,
            ),
            ShelfHitTarget::Clear
        );
        // Card 1 remove `×` button takes precedence over card body
        let rm1 = lay.cards[1].remove_rect;
        assert_eq!(
            hit_test_shelf_point((rm1.l + rm1.r) * 0.5, (rm1.t + rm1.b) * 0.5, w, h, dpi, &shelf),
            ShelfHitTarget::CardRemove(1)
        );
        // Card 0 body
        let c0 = lay.cards[0].card_rect;
        assert_eq!(
            hit_test_shelf_point(c0.l + 20.0, c0.b - 16.0, w, h, dpi, &shelf),
            ShelfHitTarget::Card(0)
        );
    }

    #[test]
    fn shelf_collapsed_badge_hit_test() {
        assert!(!hit_test_collapsed_shelf_badge(230.0, 19.0, 328.0, 38.0, 1.0, 0, true));
        assert!(!hit_test_collapsed_shelf_badge(230.0, 19.0, 328.0, 38.0, 1.0, 3, false));
        let rect = collapsed_shelf_badge_rect(328.0, 38.0, 1.0, 3).unwrap();
        assert!(hit_test_collapsed_shelf_badge(
            (rect.l + rect.r) * 0.5,
            (rect.t + rect.b) * 0.5,
            328.0,
            38.0,
            1.0,
            3,
            true,
        ));
        assert!(!hit_test_collapsed_shelf_badge(20.0, 19.0, 328.0, 38.0, 1.0, 3, true));
    }
}
