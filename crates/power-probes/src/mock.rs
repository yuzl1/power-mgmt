use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use power_core::{ProbeContext, ProbeKind, ProbeResult, StatusProbe};

#[derive(Clone)]
pub struct MockStatusProbe {
    kind: ProbeKind,
    result: Arc<Mutex<ProbeResult>>,
    calls: Arc<AtomicUsize>,
}

impl MockStatusProbe {
    pub fn new(kind: ProbeKind, result: ProbeResult) -> Self {
        Self {
            kind,
            result: Arc::new(Mutex::new(result)),
            calls: Arc::new(AtomicUsize::new(0)),
        }
    }

    pub fn set_result(&self, result: ProbeResult) {
        *self.result.lock().expect("mock probe lock") = result;
    }

    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl StatusProbe for MockStatusProbe {
    fn kind(&self) -> ProbeKind {
        self.kind
    }

    async fn probe(&self, _ctx: &ProbeContext) -> ProbeResult {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.result.lock().expect("mock probe lock").clone()
    }
}
