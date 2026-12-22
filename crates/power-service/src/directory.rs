use std::sync::Arc;

use async_trait::async_trait;
use power_core::{DriverError, NodeChannelInfo, NodeDirectory, NodeEndpoint};
use power_store::Store;

pub struct StoreNodeDirectory {
    store: Arc<Store>,
}

impl StoreNodeDirectory {
    pub fn new(store: Arc<Store>) -> Self {
        Self { store }
    }
}

#[async_trait]
impl NodeDirectory for StoreNodeDirectory {
    async fn endpoint(&self, node_id: &str) -> Result<NodeEndpoint, DriverError> {
        let node = self
            .store
            .get_node(node_id)
            .await
            .map_err(|_| DriverError::NodeNotFound(node_id.to_string()))?;
        if !node.enabled {
            return Err(DriverError::Unavailable(format!(
                "node {node_id} is disabled"
            )));
        }
        let token = self
            .store
            .decrypt_secret(&node.token_secret_id)
            .await
            .map_err(|err| DriverError::Secret(err.to_string()))?
            .as_text()?
            .to_string();
        let force_token = match &node.force_token_secret_id {
            Some(secret_id) => Some(
                self.store
                    .decrypt_secret(secret_id)
                    .await
                    .map_err(|err| DriverError::Secret(err.to_string()))?
                    .as_text()?
                    .to_string(),
            ),
            None => None,
        };
        let channels = self
            .store
            .list_node_channels(node_id)
            .await
            .map_err(|err| DriverError::Unavailable(err.to_string()))?
            .into_iter()
            .map(|channel| NodeChannelInfo {
                channel: channel.channel.clamp(0, u16::MAX as i64) as u16,
                gpio: channel.gpio.and_then(|value| u8::try_from(value).ok()),
                idle_level: channel.idle_level.clamp(0, 1) as u8,
                active_level: channel.active_level.clamp(0, 1) as u8,
                pulse_ms: channel.pulse_ms.max(0) as u32,
                max_pulse_ms: channel.max_pulse_ms.max(0) as u32,
            })
            .collect();
        Ok(NodeEndpoint {
            id: node.id,
            base_url: node.base_url,
            token,
            force_token,
            tls_verify: node.tls_verify,
            tls_fingerprint: node.tls_fingerprint,
            max_pulse_ms: node.max_pulse_ms.max(0) as u32,
            channels,
        })
    }
}
