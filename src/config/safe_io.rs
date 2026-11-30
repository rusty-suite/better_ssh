//! Écriture et sauvegarde sûres des fichiers de données de l'utilisateur.
//!
//! Pourquoi : un fichier illisible (corrompu, format d'une version future) ne doit
//! jamais être écrasé silencieusement par des valeurs par défaut lors de la prochaine
//! sauvegarde. On en garde donc une copie `<nom>.bak-<date>` avant toute réécriture.
use std::path::{Path, PathBuf};

/// Nom de la sauvegarde `<nom>.bak-<suffixe>` à côté du fichier.
fn bak_path(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(format!(".bak-{suffix}"));
    path.with_file_name(name)
}

/// Copie un fichier illisible vers `<nom>.bak-<AAAA-MM-JJ>` (suffixe `-2`, `-3`… si une
/// sauvegarde différente existe déjà ce jour-là). Idempotent : si une copie identique
/// existe, elle est réutilisée. Renvoie le chemin de la sauvegarde, `None` en cas d'échec.
pub fn backup_unreadable(path: &Path) -> Option<PathBuf> {
    let content = std::fs::read(path).ok()?;
    let date = chrono::Local::now().format("%Y-%m-%d").to_string();
    for n in 1..100 {
        let suffix = if n == 1 { date.clone() } else { format!("{date}-{n}") };
        let dest = bak_path(path, &suffix);
        match std::fs::read(&dest) {
            Ok(existing) if existing == content => return Some(dest),
            Ok(_) => continue,
            Err(_) => return std::fs::write(&dest, &content).ok().map(|_| dest),
        }
    }
    None
}

/// Copie unique avant une migration de format (`<nom>.bak-<étiquette>`) : jamais
/// écrasée si elle existe déjà, pour garder l'état d'origine d'avant la première réécriture.
pub fn backup_once(path: &Path, label: &str) -> Option<PathBuf> {
    if !path.is_file() {
        return None;
    }
    let dest = bak_path(path, label);
    if dest.exists() {
        return Some(dest);
    }
    std::fs::copy(path, &dest).ok().map(|_| dest)
}

/// Écrit via un fichier temporaire puis renomme : une coupure en cours d'écriture ne
/// laisse jamais un fichier de données tronqué.
pub fn write_atomic(path: &Path, contents: &str) -> std::io::Result<()> {
    let mut name = path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(".tmp");
    let tmp = path.with_file_name(name);
    std::fs::write(&tmp, contents)?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sauvegarde_idempotente_et_contenu_identique() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("profiles.toml");
        std::fs::write(&f, "illisible").unwrap();
        let a = backup_unreadable(&f).unwrap();
        let b = backup_unreadable(&f).unwrap();
        assert_eq!(a, b);
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "illisible");
        // Contenu différent le même jour : nouvelle copie, l'ancienne est conservée.
        std::fs::write(&f, "autre").unwrap();
        let c = backup_unreadable(&f).unwrap();
        assert_ne!(a, c);
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "illisible");
    }

    #[test]
    fn copie_unique_jamais_ecrasee() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("vault.toml");
        std::fs::write(&f, "v1").unwrap();
        let b = backup_once(&f, "v1").unwrap();
        std::fs::write(&f, "v2").unwrap();
        assert_eq!(backup_once(&f, "v1").unwrap(), b);
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "v1");
        assert!(backup_once(&d.path().join("absent"), "v1").is_none());
    }

    #[test]
    fn ecriture_atomique_remplace() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("x.toml");
        write_atomic(&f, "a").unwrap();
        write_atomic(&f, "b").unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "b");
        assert!(!d.path().join("x.toml.tmp").exists());
    }
}
