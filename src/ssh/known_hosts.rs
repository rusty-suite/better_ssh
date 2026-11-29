/// Base des clés d'hôte déjà approuvées (`known_hosts`), propre à l'application.
///
/// Format d'une ligne : `<étiquette> <algorithme> <empreinte SHA256>`, où l'étiquette
/// est `hôte` (port 22) ou `[hôte]:port`. Stocker l'empreinte plutôt que la clé suffit
/// pour détecter un changement et reste lisible pour l'utilisateur.
/// Les fonctions prennent le chemin en paramètre : testables sans toucher au profil réel.
use std::io::Write;
use std::path::{Path, PathBuf};

/// Résultat de la comparaison d'une clé présentée par le serveur.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostKeyStatus {
    /// Même clé que celle approuvée précédemment.
    Known,
    /// Hôte jamais vu (ou jamais avec cet algorithme) : demander à l'utilisateur.
    Unknown,
    /// L'hôte présente une autre clé que celle approuvée : attaque possible.
    Changed { expected: String },
}

/// Fichier par défaut, dans le dossier de données de l'application.
pub fn default_path() -> PathBuf {
    crate::config::AppConfig::config_dir().join("known_hosts")
}

/// Étiquette d'un hôte, comme dans OpenSSH (hôte en minuscules, port entre crochets si ≠ 22).
pub fn label(host: &str, port: u16) -> String {
    let host = host.to_lowercase();
    if port == crate::ssh::target::DEFAULT_PORT { host } else { format!("[{host}]:{port}") }
}

/// Compare l'empreinte présentée avec le fichier.
pub fn check(path: &Path, host: &str, port: u16, algo: &str, fingerprint: &str) -> HostKeyStatus {
    let wanted = label(host, port);
    let text = std::fs::read_to_string(path).unwrap_or_default();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let mut parts = line.split_whitespace();
        let (Some(l), Some(a), Some(fp)) = (parts.next(), parts.next(), parts.next()) else { continue };
        if l == wanted && a == algo {
            return if fp == fingerprint {
                HostKeyStatus::Known
            } else {
                HostKeyStatus::Changed { expected: fp.to_string() }
            };
        }
    }
    HostKeyStatus::Unknown
}

/// Ajoute une clé approuvée (crée le fichier et son dossier si besoin).
pub fn remember(path: &Path, host: &str, port: u16, algo: &str, fingerprint: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(f, "{} {} {}", label(host, port), algo, fingerprint)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_use_then_known_then_changed() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("known_hosts");
        assert_eq!(check(&p, "Srv", 22, "ssh-ed25519", "AAA"), HostKeyStatus::Unknown);
        remember(&p, "Srv", 22, "ssh-ed25519", "AAA").unwrap();
        assert_eq!(check(&p, "srv", 22, "ssh-ed25519", "AAA"), HostKeyStatus::Known);
        assert_eq!(
            check(&p, "srv", 22, "ssh-ed25519", "BBB"),
            HostKeyStatus::Changed { expected: "AAA".into() }
        );
        // Autre port ou autre algorithme = entrée distincte.
        assert_eq!(check(&p, "srv", 2222, "ssh-ed25519", "BBB"), HostKeyStatus::Unknown);
        assert_eq!(check(&p, "srv", 22, "ecdsa-sha2-nistp256", "CCC"), HostKeyStatus::Unknown);
    }

    #[test]
    fn label_uses_brackets_for_custom_port() {
        assert_eq!(label("H", 22), "h");
        assert_eq!(label("H", 2200), "[h]:2200");
    }
}
