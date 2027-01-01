//! Shared observation and dispatch contracts. Categories never grant play permission.
use anyhow::{ensure,Result};
use glide_uia::UiSnapshot;
use glide_core::SteeringHub;
#[derive(Clone,Copy)]
pub enum Category {
 TurnBased, StaticPuzzle, ChangingGrid, MemoryOrWord, OfflineReflex
}
impl Category {
 pub fn accepts(self,tool:&str)->bool{
 match self {
 Self::TurnBased => tool=="click",
 Self::StaticPuzzle|Self::ChangingGrid|Self::MemoryOrWord=>matches!(tool,"click"|"hotkey"),
 Self::OfflineReflex=>tool=="hotkey"
 }
 }
}
#[derive(Default)]
pub(crate) struct Recovery(u8);
impl Recovery{
 pub fn take(&mut self)->Result<()>{
 ensure!(self.0<2,"Unstable game layout or history; recovery limit reached");
 self.0+=1;
 Ok(())
 }
}
#[test]fn bounded_recovery(){
 let mut budget=Recovery::default();
 assert!(budget.take().is_ok()&&budget.take().is_ok()&&budget.take().is_err());
 assert!(!Category::OfflineReflex.accepts("click"));
}
use crate::gate::{ActionKey, DispatchCheck, ExecutionGate, GateVerdict, WindowBinding};
pub(crate) struct GameGate {
    category:Category,
    gate: ExecutionGate,
    window: WindowBinding,
    epoch: u64,
    generation: u64,
    seq: u64,
}
impl GameGate {
    fn window(s: &UiSnapshot) -> WindowBinding {
        WindowBinding {
            hwnd: s.window.hwnd,
            title: s.window.title.clone(),
            process_name: s.window.process_name.clone(),
        }
    }
    pub fn new(category:Category,s: &UiSnapshot, hub: &SteeringHub) -> Self {
        Self {
            category,gate: ExecutionGate::new(),
            window: Self::window(s),
            epoch: hub.cancel_epoch(),
            generation: hub.intent_generation(),
            seq: 0,
        }
    }
    pub fn check(
        &mut self,
        s: &UiSnapshot,
        hub: &SteeringHub,
        tool: &str,
        args: serde_json::Value,
    ) -> Result<()> {
        ensure!(self.category.accepts(tool),"Unexpected game action");
        self.seq += 1;
        self.gate.note_dom_refreshed();
        ensure!(
            !hub.is_cancelled()
                && !hub.is_paused()
                && self
                    .gate
                    .check_intent_generation(self.generation, hub.intent_generation())
                    == GateVerdict::Allow,
            "Interrupted game"
        );
        let verdict = self.gate.check_and_commit(&DispatchCheck {
            key: ActionKey {
                run_id: s.nodes[0].id.clone(),
                plan_revision: 0,
                seq: self.seq,
            },
            action_cancel_generation: self.epoch,
            current_cancel_generation: hub.cancel_epoch(),
            action_dom_generation: self.gate.dom_generation(),
            provider_ready: true,
            tool,
            args: &args,
            bound_window: Some(&self.window),
            current_window: Some(&Self::window(s)),
            consequential_authorized: false,
        });
        ensure!(verdict == GateVerdict::Allow, "Input blocked: {verdict:?}");
        Ok(())
    }
}

