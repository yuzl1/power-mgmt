mod auth_routes;
mod devices;
mod firmware;
mod maintenance;
mod nodes;
mod system;
mod websocket;

pub use auth_routes::auth_router;
pub use devices::devices_router;
pub use firmware::firmware_routes;
pub use maintenance::maintenance_routes;
pub use nodes::nodes_router;
pub use system::system_router;
pub use websocket::ws_route;
