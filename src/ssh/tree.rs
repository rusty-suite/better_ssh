//! Transfert de dossiers entiers par SFTP : plan d'envoi (dossiers à créer, fichiers à
//! envoyer) et règles de sécurité communes à l'envoi et au téléchargement.
//!
//! - L'arborescence est recréée de l'autre côté, dossiers parents d'abord.
//! - Les liens symboliques ne sont pas suivis (pas de boucle, rien hors du dossier choisi).
//! - Un nom reçu du serveur ne peut pas sortir du dossier local choisi (`..`, `/`, `\`).
//! - Profondeur bornée : une arborescence anormale ne bloque pas le programme.

use std::path::{Path, PathBuf};

/// Profondeur maximale parcourue (envoi comme téléchargement).
pub const MAX_DEPTH: usize = 64;

/// Ce qu'il faut faire sur le serveur pour un envoi.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct UploadPlan {
    /// Dossiers distants à créer, parents avant enfants.
    pub dirs: Vec<String>,
    /// (fichier local, chemin distant).
    pub files: Vec<(PathBuf, String)>,
}

/// Nom de fichier sûr : ni vide, ni `.`, ni `..`, sans séparateur ni caractère nul.
pub fn safe_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', '\0'])
}

/// `base/name` sans double barre oblique.
pub fn remote_join(base: &str, name: &str) -> String {
    format!("{}/{}", base.trim_end_matches('/'), name)
}

/// Prépare l'envoi d'éléments locaux (fichiers et dossiers) dans le dossier distant `base`.
pub fn plan_upload(items: &[PathBuf], base: &str) -> UploadPlan {
    let mut plan = UploadPlan::default();
    for item in items {
        let Some(name) = item.file_name().map(|n| n.to_string_lossy().into_owned()).filter(|n| safe_name(n)) else { continue };
        let Ok(meta) = std::fs::symlink_metadata(item) else { continue };
        let remote = remote_join(base, &name);
        if meta.is_dir() {
            add_dir(&mut plan, item, &remote, 0);
        } else if meta.is_file() {
            plan.files.push((item.clone(), remote));
        }
    }
    plan
}

fn add_dir(plan: &mut UploadPlan, local: &Path, remote: &str, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    plan.dirs.push(remote.to_string());
    let Ok(read) = std::fs::read_dir(local) else { return };
    let mut entries: Vec<_> = read.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name().to_string_lossy().into_owned();
        // Liens symboliques ignorés : `file_type` ne les suit pas.
        let Ok(kind) = e.file_type() else { continue };
        if !safe_name(&name) || kind.is_symlink() {
            continue;
        }
        let child = remote_join(remote, &name);
        if kind.is_dir() {
            add_dir(plan, &e.path(), &child, depth + 1);
        } else if kind.is_file() {
            plan.files.push((e.path(), child));
        }
    }
}

/// `path` est `dir` lui-même ou se trouve dessous (chemins distants `/`).
pub fn is_under(path: &str, dir: &str) -> bool {
    let dir = dir.trim_end_matches('/');
    path == dir || path.strip_prefix(dir).is_some_and(|rest| rest.starts_with('/'))
}

impl UploadPlan {
    /// Le même envoi sans les fichiers déjà présents sur le serveur (choix « Ignorer les
    /// existants ») ; les dossiers sont gardés, les créer à nouveau est sans effet.
    pub fn without(&self, existing: &[String]) -> UploadPlan {
        UploadPlan {
            dirs: self.dirs.clone(),
            files: self.files.iter().filter(|(_, r)| !existing.contains(r)).cloned().collect(),
        }
    }

    /// Rien à faire : aucun dossier à créer et aucun fichier à envoyer.
    pub fn is_empty(&self) -> bool {
        self.dirs.is_empty() && self.files.is_empty()
    }
}

/// Chemin local d'un élément distant téléchargé dans `dir` ; `None` si son nom sortirait du dossier.
pub fn local_child(dir: &Path, name: &str) -> Option<PathBuf> {
    safe_name(name).then(|| dir.join(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("bssh_tree_{}_{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn folder_tree_is_recreated_parents_first() {
        let d = temp("plan");
        let root = d.join("projet");
        std::fs::create_dir_all(root.join("src/ui")).unwrap();
        std::fs::create_dir_all(root.join("vide")).unwrap();
        std::fs::write(root.join("README.md"), "x").unwrap();
        std::fs::write(root.join("src/main.rs"), "x").unwrap();
        std::fs::write(root.join("src/ui/mod.rs"), "x").unwrap();
        let seul = d.join("seul.txt");
        std::fs::write(&seul, "x").unwrap();
        let plan = plan_upload(&[root, seul], "/home/user/");
        assert_eq!(plan.dirs, ["/home/user/projet", "/home/user/projet/src", "/home/user/projet/src/ui", "/home/user/projet/vide"]);
        let remotes: Vec<&str> = plan.files.iter().map(|(_, r)| r.as_str()).collect();
        assert_eq!(remotes, ["/home/user/projet/README.md", "/home/user/projet/src/main.rs", "/home/user/projet/src/ui/mod.rs", "/home/user/seul.txt"]);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn names_from_the_server_cannot_escape_the_local_folder() {
        let dir = Path::new("/tmp/telechargement");
        assert_eq!(local_child(dir, "rapport.pdf"), Some(dir.join("rapport.pdf")));
        for bad in ["..", ".", "", "../etc", "a/b", "a\\b", "x\0y"] {
            assert_eq!(local_child(dir, bad), None, "{bad:?}");
        }
    }

    #[test]
    fn skipping_existing_files_keeps_the_rest_of_the_upload() {
        let plan = UploadPlan {
            dirs: vec!["/srv/site".into()],
            files: vec![(PathBuf::from("a"), "/srv/site/index.html".into()), (PathBuf::from("b"), "/srv/site/.env".into())],
        };
        let rest = plan.without(&["/srv/site/.env".to_string()]);
        assert_eq!(rest.dirs, ["/srv/site"]);
        assert_eq!(rest.files, [(PathBuf::from("a"), "/srv/site/index.html".to_string())]);
        assert!(!rest.is_empty());
        assert!(UploadPlan::default().is_empty());
    }

    #[test]
    fn paths_under_a_folder_are_recognised() {
        assert!(is_under("/srv/site/a.txt", "/srv/site"));
        assert!(is_under("/srv/site", "/srv/site/"));
        assert!(!is_under("/srv/site2/a.txt", "/srv/site"));
        assert!(is_under("/a", "/"));
    }

    #[test]
    fn remote_paths_have_single_slashes() {
        assert_eq!(remote_join("/", "a"), "/a");
        assert_eq!(remote_join("/srv/www/", "a"), "/srv/www/a");
        assert_eq!(remote_join("dossier", "a"), "dossier/a");
    }
}
