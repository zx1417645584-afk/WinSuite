//! Isolated QuickJS-NG sandbox powered by `rquickjs` (1:1 replacement for `NativeQjsSandbox.cpp`).
//!
//! Enforces strict heap memory cap, call stack cap, and per-eval wall-clock deadline interrupt.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rquickjs::{CatchResultExt, Context, Runtime, Value};

struct SandboxInner {
    runtime: Runtime,
    context: Context,
    epoch: Instant,
    deadline_ns: Arc<AtomicU64>,
    timed_out: Arc<AtomicBool>,
}

pub struct QjsSandbox {
    inner: Mutex<SandboxInner>,
}

// Safety: `SandboxInner` is strictly guarded by `Mutex` and never shared concurrently across threads.
unsafe impl Send for QjsSandbox {}
unsafe impl Sync for QjsSandbox {}

impl QjsSandbox {
    pub fn create(max_memory_bytes: u32, max_stack_bytes: u32) -> Option<Self> {
        let runtime = Runtime::new().ok()?;
        let mem_cap = if max_memory_bytes < (1 << 20) {
            4u32 << 20
        } else {
            max_memory_bytes.min(32 << 20)
        };
        let stack_cap = if max_stack_bytes < (64 << 10) {
            512u32 << 10
        } else {
            max_stack_bytes.min(2 << 20)
        };
        runtime.set_memory_limit(mem_cap as usize);
        runtime.set_max_stack_size(stack_cap as usize);

        let epoch = Instant::now();
        let deadline_ns = Arc::new(AtomicU64::new(0));
        let timed_out = Arc::new(AtomicBool::new(false));
        let dl_cb = Arc::clone(&deadline_ns);
        let to_cb = Arc::clone(&timed_out);
        runtime.set_interrupt_handler(Some(Box::new(move || {
            let limit = dl_cb.load(Ordering::Relaxed);
            if limit == 0 {
                return false;
            }
            if (epoch.elapsed().as_nanos() as u64) >= limit {
                to_cb.store(true, Ordering::Release);
                return true;
            }
            false
        })));

        let context = Context::full(&runtime).ok()?;
        Some(Self {
            inner: Mutex::new(SandboxInner {
                runtime,
                context,
                epoch,
                deadline_ns,
                timed_out,
            }),
        })
    }

    pub fn run_gc(&self) {
        if let Ok(guard) = self.inner.lock() {
            guard.runtime.run_gc();
        }
    }

    pub fn eval(&self, script: &str, timeout_ms: i32) -> Result<String, String> {
        if script.is_empty() {
            return Err("Invalid sandbox handle or empty script".to_string());
        }
        let guard = self.inner.lock().map_err(|_| "Sandbox lock poisoned".to_string())?;
        let eff_ms = if timeout_ms <= 0 {
            80u64
        } else {
            (timeout_ms as u64).min(1000)
        };
        guard.timed_out.store(false, Ordering::Release);
        let target_ns = (guard.epoch.elapsed() + Duration::from_millis(eff_ms)).as_nanos() as u64;
        guard.deadline_ns.store(target_ns.max(1), Ordering::Release);

        let eval_result = guard.context.with(|ctx| -> Result<String, String> {
            let val: Value<'_> = match ctx.eval::<Value<'_>, _>(script).catch(&ctx) {
                Ok(v) => v,
                Err(caught) => {
                    if guard.timed_out.load(Ordering::Acquire) {
                        return Err("JS execution timed out".to_string());
                    }
                    return Err(format!("{caught}"));
                }
            };

            // Drain any pending microtask jobs (bounded by interrupt deadline)
            let _ = ctx.drain_jobs();

            if val.is_undefined() || val.is_null() {
                Ok("null".to_string())
            } else if let Some(s) = val.as_string() {
                Ok(s.to_string().unwrap_or_default())
            } else {
                match ctx.json_stringify(val.clone()) {
                    Ok(Some(js_str)) => Ok(js_str.to_string().unwrap_or_else(|_| "null".into())),
                    _ => {
                        let fallback = val
                            .get::<rquickjs::Coerced<String>>()
                            .map(|c| c.0)
                            .unwrap_or_else(|_| "null".into());
                        Ok(fallback)
                    }
                }
            }
        });

        guard.deadline_ns.store(0, Ordering::Release);
        if guard.timed_out.load(Ordering::Acquire) {
            return Err("JS execution timed out".to_string());
        }
        eval_result
    }
}
