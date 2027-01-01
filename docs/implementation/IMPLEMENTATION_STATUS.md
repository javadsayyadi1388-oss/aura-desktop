# AURA Desktop — Implementation Status

Baseline: AliSharjeell/BUADive v5.0.0, commit 7f2f305 (verified). Branch: aura-desktop.
Pack docs preserved in ../AURA_Desktop_Execution_Pack (outside repo).

## Phase 0 — Audit (done)
- Workspace crates: buadive-core, buadive-uia, buadive-cursor, buadive-providers, buadive-voice, buadive-agent, buadive-app. Rust edition 2024, MIT.
- Custom STT work lives in fork javad-devop/BUADive, not in this baseline.

## Phase 1 — Safe execution core (P0, in progress)
- Added `crates/aura-safety`: typed Action lifecycle (Proposed/Approved/Executed/Verified/Rejected/Cancelled/UnknownOutcome), Mode default Preview, central SafetyGate (generation fencing, Never-Share, R3/R4 confirmation, background high-risk block), single DesktopLease, AgentRuntime dispatch gate→executor→verify, Stop releases inputs + fences stale actions, FakeExecutor. 5 unit tests.
- Wired into buadive-app/agent input paths (2027-01-01): `ToolExecutor` holds an
  `AuraSafety` gate (Preview by default); `execute_batch_step` is the single choke
  point for click/type/hotkey/scroll/drag and actuating UIA patterns, with risk
  classification (consent-flagged = R3, needs independent confirmation threaded
  from the confirm dialog; unknown tools R3). Direct-input helpers found by audit
  (sandbox coordinate click, tic-tac-toe, chess bot, repeat-game taps, focus_hwnd)
  all hold gate permits and re-check generation per injection, so Stop fences them.
  Construction points: the four user-invoked main.rs executors select Drive
  explicitly; both MCP executors stay Preview (observe/status/stop only, no direct
  injection until a P1 mode grant). Stop paths call `stop_safety()` (fence + release).
  Note: `confirm_dialog_enabled=false` no longer bypasses R3 — the gate still
  requires real confirmation. Windows real-input behavior untested (Linux server).

## Remaining
- P1 modes/UX, voice/Persian corpus, perception, providers/secrets, MCP/plugins/skills, memory/workflows; P2 polish/installer.
- Windows 10/11 not tested (Linux server). No push (user away; approval cards not triggered).
