use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use power_core::{
    DriverCaps, DriverError, DriverKind, PowerCommand, PowerContext, PowerDriver, PowerOutcome,
    SelfTestReport,
};
use serde_json::json;

#[derive(Debug, Clone, serde::Serialize)]
pub struct MockCall {
    pub command: String,
    pub action: String,
    pub request_id: String,
    pub duration_ms: Option<u32>,
    pub failed: bool,
}

#[derive(Clone)]
pub struct MockPowerDriver {
    kind: DriverKind,
    calls: Arc<Mutex<Vec<MockCall>>>,
    busy: Arc<AtomicBool>,
    fail: Arc<AtomicBool>,
    delay_ms: Arc<Mutex<u64>>,
    release_calls: Arc<AtomicUsize>,
}

impl MockPowerDriver {
    pub fn new(kind: DriverKind) -> Self {
        Self {
            kind,
            calls: Arc::new(Mutex::new(Vec::new())),
            busy: Arc::new(AtomicBool::new(false)),
            fail: Arc::new(AtomicBool::new(false)),
            delay_ms: Arc::new(Mutex::new(0)),
            release_calls: Arc::new(AtomicUsize::new(0)),
        }
    }

    pub fn set_fail(&self, fail: bool) {
        self.fail.store(fail, Ordering::SeqCst);
    }

    pub fn set_delay_ms(&self, delay_ms: u64) {
        *self.delay_ms.lock().expect("mock delay lock") = delay_ms;
    }

    pub fn calls(&self) -> Vec<MockCall> {
        self.calls.lock().expect("mock calls lock").clone()
    }

    pub fn call_count(&self) -> usize {
        self.calls.lock().expect("mock calls lock").len()
    }

    pub fn last_call(&self) -> Option<MockCall> {
        self.calls.lock().expect("mock calls lock").last().cloned()
    }

    pub fn release_count(&self) -> usize {
        self.release_calls.load(Ordering::SeqCst)
    }
}

struct MockBusy(Arc<AtomicBool>);

impl Drop for MockBusy {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

#[async_trait::async_trait]
impl PowerDriver for MockPowerDriver {
    fn kind(&self) -> DriverKind {
        self.kind
    }

    fn caps(&self) -> DriverCaps {
        DriverCaps {
            channels: 1,
            max_pulse_ms: 1000,
            supports_hold: true,
            supports_reset: true,
            supports_read_state: false,
        }
    }

    async fn execute(
        &self,
        cmd: PowerCommand,
        ctx: &PowerContext,
    ) -> Result<PowerOutcome, DriverError> {
        if self.busy.swap(true, Ordering::SeqCst) {
            return Err(DriverError::Busy("mock channel is busy".into()));
        }
        let _guard = MockBusy(Arc::clone(&self.busy));
        let command = match cmd {
            PowerCommand::Pulse { .. } => "pulse",
            PowerCommand::Reset { .. } => "reset",
            PowerCommand::Hold { .. } => "hold",
            PowerCommand::Execute => "execute",
        }
        .to_string();
        let duration_ms = cmd.duration_ms();
        let delay_ms = *self.delay_ms.lock().expect("mock delay lock");
        if delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        }
        let failed = self.fail.load(Ordering::SeqCst);
        self.calls.lock().expect("mock calls lock").push(MockCall {
            command: command.clone(),
            action: ctx.action.to_string(),
            request_id: ctx.request_id.clone(),
            duration_ms,
            failed,
        });
        if failed {
            return Err(DriverError::Unavailable("injected mock failure".into()));
        }
        Ok(PowerOutcome {
            driver: self.kind,
            channel: None,
            effective_ms: duration_ms,
            detail: json!({"mock": true, "command": command}),
        })
    }

    async fn release(&self, _ctx: &PowerContext) -> Result<(), DriverError> {
        self.release_calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn self_test(&self, _ctx: &PowerContext) -> Result<SelfTestReport, DriverError> {
        Ok(SelfTestReport {
            ok: true,
            detail: json!({"mock": true, "kind": self.kind.as_str()}),
        })
    }
}
