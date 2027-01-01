//! AURA P0 safe-execution core: typed lifecycle, single lease, intent
//! generation fencing, central safety gate, Never-Share, fake executor.
use std::collections::HashSet;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Risk { R0, R1, R2, R3, R4 }
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode { Preview, Guide, Background, Drive }
impl Default for Mode { fn default() -> Self { Mode::Preview } }
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State { Proposed, Approved, Executed, Verified, Rejected, Cancelled, UnknownOutcome }

#[derive(Clone, Debug)]
pub struct Action { pub id: u64, pub generation: u64, pub risk: Risk, pub label: String, pub state: State }

pub struct SafetyGate { pub mode: Mode, pub never_share: HashSet<String> }
impl SafetyGate {
    pub fn new() -> Self { Self { mode: Mode::default(), never_share: HashSet::new() } }
    /// Returns Ok(()) if action may execute; Err(reason) otherwise.
    pub fn evaluate(&self, a: &Action, current_generation: u64, confirmed: bool) -> Result<(), &'static str> {
        if a.generation != current_generation { return Err("stale intent generation"); }
        if self.never_share.iter().any(|s| a.label.contains(s.as_str())) { return Err("never-share match"); }
        match self.mode {
            Mode::Preview | Mode::Guide => return Err("preview/guide: no real input"),
            Mode::Background if matches!(a.risk, Risk::R3 | Risk::R4) => return Err("background: high risk blocked"),
            _ => {}
        }
        if matches!(a.risk, Risk::R3 | Risk::R4) && !confirmed { return Err("R3/R4 requires independent confirmation"); }
        Ok(())
    }
}

/// Single desktop-input lease: at most one task holds it.
pub struct DesktopLease { holder: Option<u64>, pub generation: u64 }
impl DesktopLease {
    pub fn new() -> Self { Self { holder: None, generation: 0 } }
    pub fn acquire(&mut self, task: u64) -> bool {
        if self.holder.is_none() { self.holder = Some(task); true } else { self.holder == Some(task) }
    }
    pub fn release(&mut self, task: u64) { if self.holder == Some(task) { self.holder = None; } }
    /// New user intent fences stale actions and cancels current holder.
    pub fn new_intent(&mut self) -> u64 { self.generation += 1; self.holder = None; self.generation }
}

pub trait DesktopExecutor { fn execute(&mut self, a: &mut Action) -> Result<(), &'static str>; fn release_all_inputs(&mut self); }

#[derive(Default)]
pub struct FakeExecutor { pub executed: Vec<u64>, pub released: bool }
impl DesktopExecutor for FakeExecutor {
    fn execute(&mut self, a: &mut Action) -> Result<(), &'static str> {
        self.executed.push(a.id); a.state = State::Executed; Ok(())
    }
    fn release_all_inputs(&mut self) { self.released = true; }
}

/// Central runtime: every action passes gate -> executor -> verify.
pub struct AgentRuntime<E: DesktopExecutor> { pub gate: SafetyGate, pub lease: DesktopLease, pub executor: E }
impl<E: DesktopExecutor> AgentRuntime<E> {
    pub fn dispatch(&mut self, task: u64, a: &mut Action, confirmed: bool, verify: impl Fn(&Action) -> bool) -> Result<State, &'static str> {
        self.gate.evaluate(a, self.lease.generation, confirmed).map_err(|e| { a.state = State::Rejected; e })?;
        if !self.lease.acquire(task) { return Err("desktop lease held by another task"); }
        a.state = State::Approved;
        self.executor.execute(a)?;
        a.state = if verify(a) { State::Verified } else { State::UnknownOutcome };
        Ok(a.state)
    }
    pub fn stop(&mut self) { self.lease.new_intent(); self.executor.release_all_inputs(); }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn act(generation: u64, risk: Risk) -> Action { Action { id: 1, generation, risk, label: "click".into(), state: State::Proposed } }
    fn rt(mode: Mode) -> AgentRuntime<FakeExecutor> {
        let mut g = SafetyGate::new(); g.mode = mode;
        AgentRuntime { gate: g, lease: DesktopLease::new(), executor: FakeExecutor::default() }
    }
    #[test] fn preview_never_executes() {
        let mut r = rt(Mode::Preview); let mut a = act(0, Risk::R0);
        assert!(r.dispatch(1, &mut a, true, |_| true).is_err()); assert!(r.executor.executed.is_empty());
    }
    #[test] fn stale_generation_fenced() {
        let mut r = rt(Mode::Drive); r.lease.new_intent(); let mut a = act(0, Risk::R0);
        assert_eq!(r.dispatch(1, &mut a, true, |_| true), Err("stale intent generation"));
    }
    #[test] fn r3_needs_confirmation() {
        let mut r = rt(Mode::Drive); let mut a = act(0, Risk::R3);
        assert!(r.dispatch(1, &mut a, false, |_| true).is_err());
        assert_eq!(r.dispatch(1, &mut a, true, |_| true), Ok(State::Verified));
    }
    #[test] fn never_share_blocks() {
        let mut r = rt(Mode::Drive); r.gate.never_share.insert("password".into());
        let mut a = act(0, Risk::R0); a.label = "type password".into();
        assert!(r.dispatch(1, &mut a, true, |_| true).is_err());
    }
    #[test] fn lease_single_holder_and_stop_releases() {
        let mut r = rt(Mode::Drive); let mut a = act(0, Risk::R0);
        assert!(r.dispatch(1, &mut a, true, |_| false).is_ok());
        assert_eq!(a.state, State::UnknownOutcome); // executed != verified
        let mut b = act(0, Risk::R0); b.id = 2;
        assert!(r.dispatch(2, &mut b, true, |_| true).is_err()); // lease held
        r.stop(); assert!(r.executor.released);
    }
    #[test] fn guide_and_background_block_input() {
        let mut r = rt(Mode::Guide); let mut a = act(0, Risk::R0);
        assert!(r.dispatch(1, &mut a, true, |_| true).is_err());
        assert!(r.executor.executed.is_empty());
        // Background may do low-risk work but never R3/R4, even confirmed.
        let mut r = rt(Mode::Background); let mut a = act(0, Risk::R3);
        assert!(r.dispatch(1, &mut a, true, |_| true).is_err());
        assert!(r.executor.executed.is_empty());
        let mut b = act(0, Risk::R1); b.id = 2;
        assert_eq!(r.dispatch(1, &mut b, false, |_| true), Ok(State::Verified));
    }
    #[test] fn stop_fences_stale_actions_and_releases() {
        let mut r = rt(Mode::Drive); let mut a = act(0, Risk::R1);
        assert!(r.dispatch(1, &mut a, false, |_| true).is_ok());
        r.stop();
        assert!(r.executor.released);
        // An action proposed before Stop carries the old generation.
        let mut stale = act(0, Risk::R1); stale.id = 2;
        assert_eq!(r.dispatch(1, &mut stale, false, |_| true), Err("stale intent generation"));
        assert_eq!(stale.state, State::Rejected);
        assert_eq!(r.executor.executed, vec![1]);
    }
    #[test] fn rejected_action_never_reaches_executor() {
        let mut r = rt(Mode::Drive); let mut a = act(0, Risk::R4);
        assert!(r.dispatch(1, &mut a, false, |_| true).is_err());
        assert_eq!(a.state, State::Rejected);
        assert!(r.executor.executed.is_empty());
    }
}
