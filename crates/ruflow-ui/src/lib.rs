//! Native desktop UI (placeholder while the app is being built).
use ruflow_client::MlflowClient;

pub fn run(
    _client: MlflowClient,
    _served: Option<std::net::SocketAddr>,
) -> Result<(), Box<dyn std::error::Error>> {
    Ok(())
}
