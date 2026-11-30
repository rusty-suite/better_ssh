/// Module de configuration : profils SSH, vault chiffré, paramètres globaux.
pub mod local_key;
pub mod profile;
pub mod safe_io;
pub mod secret;
pub mod vault;

pub use profile::{AppConfig, AuthMethod, ConnectionProfile};
pub use vault::{MasterKeyCheck, Vault, VaultMode};
