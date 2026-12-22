use std::net::SocketAddr;

use powerd_mock_node::{router, MockChannelConfig, MockNode, MockNodeConfig};

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let listen: SocketAddr = env_or("MOCK_NODE_ADDR", "127.0.0.1:8787").parse()?;
    let channel_count: u16 = env_or("MOCK_NODE_CHANNELS", "1").parse()?;
    if channel_count == 0 || channel_count > 8 {
        return Err("MOCK_NODE_CHANNELS must be between 1 and 8".into());
    }
    let mut config = MockNodeConfig::single_channel(
        env_or("MOCK_NODE_ID", "mock-node-1"),
        env_or("MOCK_NODE_TOKEN", "dev-node-token-change-me"),
    );
    config.force_token = env_or("MOCK_NODE_FORCE_TOKEN", "dev-force-token-change-me");
    config.ip = env_or("MOCK_NODE_IP", "127.0.0.1");
    config.channels = (0..channel_count)
        .map(|channel| MockChannelConfig {
            channel,
            gpio: Some((4 + channel) as u8),
            name: Some(format!("CH{}", channel + 1)),
            idle_level: 0,
            active_level: 1,
            pulse_ms: 150,
            max_pulse_ms: 1000,
            fault: false,
        })
        .collect();

    let node = MockNode::new(config)?;
    let listener = tokio::net::TcpListener::bind(listen).await?;
    tracing::info!(%listen, node_id = %node.config().node_id, channels = channel_count, "mock ESP32-C3 node listening");
    axum::serve(listener, router(node)).await?;
    Ok(())
}
