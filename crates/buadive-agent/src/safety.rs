//! AURA safety wiring: every real desktop-input path in this crate must hold
//! an [`InputPermit`] from [`AuraSafety`] before it can reach the OS layer in
//! `buadive-cursor` (or an actuating UIA pattern via `ToolExecutor`).
//!
//! The policy itself lives in `aura-safety` (typed lifecycle, Preview by
//! default, generation fencing, single desktop lease, Never-Share, mandatory
//! R3/R4 confirmation). This module is only the adapter that classifies tools
//! and hands out permits; it never injects input itself.

use aura_safety::{Action, DesktopLease, Mode, Risk, SafetyGate, State};
use parking_lot::Mutex;
use serde_json::Value;
use std::sync::Arc;

pub use aura_safety::{Mode as SafetyMode, Risk as SafetyRisk, State as SafetyState};

struct Inner {
    gate: SafetyGate,
    lease: DesktopLease,
    next_id: u64,
    next_task: u64,
}

/// Shared handle to the AURA safety gate + desktop lease. Cloning shares the
/// same gate, so every `ToolExecutor` clone and every direct-input helper
/// (sandbox, tic-tac-toe, chess bot, repeat-game) is fenced by one lease.
#[derive(Clone)]
pub struct AuraSafety {
    inner: Arc<Mutex<Inner>>,
}

impl Default for AuraSafety {
    fn default() -> Self {
        Self::new()
    }
}

impl AuraSafety {
    /// Default mode is Preview: no real input is injected until a caller
    /// explicitly selects another mode with [`AuraSafety::with_mode`].
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                gate: SafetyGate::new(),
                lease: DesktopLease::new(),
                next_id: 1,
                next_task: 1,
            })),
        }
    }

    pub fn with_mode(mode: Mode) -> Self {
        let safety = Self::new();
        safety.set_mode(mode);
        safety
    }

    pub fn mode(&self) -> Mode {
        self.inner.lock().gate.mode
    }

    pub fn set_mode(&self, mode: Mode) {
        self.inner.lock().gate.mode = mode;
    }

    /// Labels containing any Never-Share pattern are always rejected.
    pub fn add_never_share(&self, pattern: impl Into<String>) {
        self.inner.lock().gate.never_share.insert(pattern.into());
    }

    /// Authorize one input action. On success the returned permit holds the
    /// single desktop lease until it is dropped; on failure nothing may be
    /// injected. `label` must never contain typed text or clipboard content.
    pub fn authorize(
        &self,
        label: &str,
        risk: Risk,
        confirmed: bool,
    ) -> Result<InputPermit, String> {
        let mut inner = self.inner.lock();
        let id = inner.next_id;
        inner.next_id += 1;
        let task = inner.next_task;
        inner.next_task += 1;
        let mut action = Action {
            id,
            generation: inner.lease.generation,
            risk,
            label: label.to_string(),
            state: State::Proposed,
        };
        if let Err(reason) = inner
            .gate
            .evaluate(&action, inner.lease.generation, confirmed)
        {
            action.state = State::Rejected;
            return Err(reason.to_string());
        }
        if !inner.lease.acquire(task) {
            action.state = State::Rejected;
            return Err("desktop lease held by another task".to_string());
        }
        action.state = State::Approved;
        Ok(InputPermit {
            inner: Arc::clone(&self.inner),
            task,
            generation: action.generation,
            action,
        })
    }

    /// Authorize a `ToolExecutor` tool call. Returns `None` for read-only
    /// observation tools that inject nothing, otherwise the gate decision.
    /// `approval_label` is the existing consent classification: any tool the
    /// consent layer flags as consequential is R3 and needs `confirmed`.
    pub fn authorize_tool(
        &self,
        tool: &str,
        args: &Value,
        approval_label: Option<&str>,
        confirmed: bool,
    ) -> Option<Result<InputPermit, String>> {
        let risk = classify_tool(tool, args, approval_label)?;
        // Never put typed text / clipboard content in the label.
        let label = match approval_label {
            Some(label) => format!("{tool} {label}"),
            None => tool.to_string(),
        };
        Some(self.authorize(&label, risk, confirmed))
    }

    /// Stop: fence every outstanding permit as stale and release all held
    /// synthetic inputs.
    pub fn stop(&self) -> (usize, usize) {
        let mut released = (0, 0);
        self.stop_with(|| {
            released = buadive_cursor::emergency_release_all_inputs();
        });
        released
    }

    fn stop_with(&self, release: impl FnOnce()) {
        {
            let mut inner = self.inner.lock();
            inner.lease.new_intent();
        }
        release();
    }
}

/// Proof that the safety gate approved one input action. Holding it holds the
/// desktop lease; dropping it releases the lease. Long-running input loops
/// must call [`InputPermit::check`] before each injection so a Stop (which
/// bumps the intent generation) fences them immediately.
pub struct InputPermit {
    inner: Arc<Mutex<Inner>>,
    task: u64,
    generation: u64,
    pub action: Action,
}

impl InputPermit {
    pub fn check(&self) -> Result<(), String> {
        if self.inner.lock().lease.generation != self.generation {
            return Err("stale intent generation".to_string());
        }
        Ok(())
    }

    /// Executed is not Verified: callers record execution first, then the
    /// verification outcome separately.
    pub fn mark_executed(&mut self) {
        self.action.state = State::Executed;
    }

    pub fn mark_verified(&mut self, verified: bool) {
        self.action.state = if verified {
            State::Verified
        } else {
            State::UnknownOutcome
        };
    }
}

impl Drop for InputPermit {
    fn drop(&mut self) {
        self.inner.lock().lease.release(self.task);
    }
}

/// Risk classification for executor tools. `None` = read-only, injects
/// nothing, no permit needed. Unknown tools are R3 (default-deny without
/// independent confirmation), matching the consent layer.
pub fn classify_tool(tool: &str, args: &Value, approval_label: Option<&str>) -> Option<Risk> {
    if approval_label.is_some() {
        return Some(Risk::R3);
    }
    Some(match tool {
        // Observation / overlay only: no OS input, no actuation.
        "wait" | "watch_dom" | "inspect" | "list_windows" | "list_apps" | "list_files"
        | "read_file" | "screenshot" | "snippet" | "memory_search" | "memory_read"
        | "show_numbers" | "hide_numbers" | "annotate_screen" | "highlight"
        | "clear_annotations" | "app_control" | "done" => return None,
        // Navigation-grade input.
        "scroll" | "relative_move" | "focus_window" | "switch_tab" | "expand" | "escape" => {
            Risk::R1
        }
        "window_control" => {
            if args.get("action").and_then(Value::as_str) == Some("close") {
                Risk::R3
            } else {
                Risk::R1
            }
        }
        // State-changing input.
        "click"
        | "click_number"
        | "toggle"
        | "select"
        | "type_text"
        | "hotkey"
        | "press"
        | "press_key"
        | "keypress"
        | "key"
        | "hold_key"
        | "drag"
        | "drag_drop"
        | "draw_strokes"
        | "open_app"
        | "open_url"
        | "open_path"
        | "clipboard_write"
        | "clipboard_copy_files"
        | "memory_save" => Risk::R2,
        _ => Risk::R3,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn preview_injects_nothing() {
        let safety = AuraSafety::new();
        assert_eq!(safety.mode(), Mode::Preview);
        let mut injected = false;
        if let Some(Ok(_permit)) =
            safety.authorize_tool("click", &json!({"x": 1, "y": 2}), None, true)
        {
            injected = true;
        }
        assert!(!injected, "Preview must never hand out an input permit");
    }

    #[test]
    fn high_risk_without_confirmation_injects_nothing() {
        let safety = AuraSafety::with_mode(Mode::Drive);
        let mut injected = false;
        if let Some(Ok(_permit)) =
            safety.authorize_tool("click", &json!({"name": "Send"}), Some("Send"), false)
        {
            injected = true;
        }
        assert!(!injected, "R3 without confirmation must not inject");
        // With independent confirmation the same action is allowed.
        assert!(matches!(
            safety.authorize_tool("click", &json!({"name": "Send"}), Some("Send"), true),
            Some(Ok(_))
        ));
    }

    #[test]
    fn stale_permit_is_fenced_after_stop() {
        let safety = AuraSafety::with_mode(Mode::Drive);
        let permit = safety.authorize("click", Risk::R2, false).unwrap();
        assert!(permit.check().is_ok());
        let mut released = false;
        safety.stop_with(|| released = true);
        assert!(released, "Stop must release held inputs");
        assert_eq!(permit.check(), Err("stale intent generation".to_string()));
    }

    #[test]
    fn lease_allows_one_input_task_at_a_time() {
        let safety = AuraSafety::with_mode(Mode::Drive);
        let first = safety.authorize("click", Risk::R2, false).unwrap();
        assert!(safety.authorize("type_text", Risk::R2, false).is_err());
        drop(first);
        assert!(safety.authorize("type_text", Risk::R2, false).is_ok());
    }

    #[test]
    fn never_share_blocks_matching_label() {
        let safety = AuraSafety::with_mode(Mode::Drive);
        safety.add_never_share("password");
        assert!(
            safety
                .authorize("click password field", Risk::R2, true)
                .is_err()
        );
    }

    #[test]
    fn classification_is_default_deny_for_unknown_tools() {
        assert_eq!(classify_tool("screenshot", &json!({}), None), None);
        assert_eq!(classify_tool("scroll", &json!({}), None), Some(Risk::R1));
        assert_eq!(classify_tool("click", &json!({}), None), Some(Risk::R2));
        assert_eq!(
            classify_tool("window_control", &json!({"action": "close"}), None),
            Some(Risk::R3)
        );
        assert_eq!(
            classify_tool("future_tool", &json!({}), None),
            Some(Risk::R3)
        );
        assert_eq!(
            classify_tool("read_file", &json!({"path": "~/.ssh/id_rsa"}), Some("read")),
            Some(Risk::R3)
        );
    }
}
