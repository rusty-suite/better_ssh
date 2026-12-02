/// Module SSH : gestion des sessions, authentification par clé et SFTP.
/// Toutes les opérations réseau tournent dans des tokio tasks séparées du
/// thread UI pour ne jamais bloquer l'interface.
pub mod auth;
pub mod key_auth;
pub mod known_hosts;
pub mod session;
pub mod sftp;
pub mod target;
pub mod tree;

#[cfg(test)]
mod tests;
