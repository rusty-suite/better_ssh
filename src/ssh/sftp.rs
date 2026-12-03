/// Client SFTP construit au-dessus d'une session SSH russh.
/// Offre les opérations courantes : liste de répertoire, téléchargement,
/// upload, création de dossier, suppression et renommage.
use anyhow::Result;
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::OpenFlags;
use std::path::PathBuf;
use tokio::io::AsyncWriteExt;

/// Écrit un fichier distant entier : créé s'il n'existe pas, vidé s'il existe.
///
/// `SftpSession::write` de russh-sftp ouvre le fichier en écriture seule, sans création
/// ni troncature : un nouveau fichier échouait (« No such file ») et un fichier existant
/// plus long gardait la fin de son ancien contenu. Utilisé pour tous les envois.
pub async fn write_file(session: &SftpSession, path: &str, data: &[u8]) -> Result<()> {
    let mut file = session.open_with_flags(path, OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE).await?;
    file.write_all(data).await?;
    // Fermeture explicite : le serveur confirme que tout est écrit avant le message « envoyé ».
    file.shutdown().await?;
    Ok(())
}

// ─── Entrée de répertoire ─────────────────────────────────────────────────────

/// Représentation d'un fichier ou dossier distant, normalisée pour l'UI.
#[derive(Debug, Clone)]
pub struct RemoteEntry {
    /// Nom du fichier/dossier (sans chemin parent).
    pub name: String,
    /// Chemin absolu complet sur le serveur distant.
    pub path: String,
    /// true si c'est un répertoire.
    pub is_dir: bool,
    /// Taille en octets (0 si inconnue ou pour les dossiers).
    pub size: u64,
    /// Timestamp de dernière modification (secondes Unix), si disponible.
    pub modified: Option<u64>,
    /// Bits de permissions Unix (ex: 0o755), si disponibles.
    pub permissions: Option<u32>,
    /// UID du propriétaire (numérique POSIX), si disponible via SFTP.
    pub owner_uid: Option<u32>,
    /// GID du groupe propriétaire (numérique POSIX), si disponible via SFTP.
    pub group_gid: Option<u32>,
}

// ─── Client SFTP ─────────────────────────────────────────────────────────────

/// Wrapping de `russh_sftp::client::SftpSession` avec des méthodes de haut niveau.
pub struct SftpClient {
    session: SftpSession,
}

impl SftpClient {
    pub fn new(session: SftpSession) -> Self {
        Self { session }
    }

    /// Liste le contenu d'un répertoire distant.
    /// Les entrées sont triées : dossiers en premier, puis fichiers, alphabétiquement.
    pub async fn list_dir(&self, path: &str) -> Result<Vec<RemoteEntry>> {
        let dir = self.session.read_dir(path).await?;
        let mut entries = Vec::new();
        for item in dir {
            let meta = item.metadata();
            entries.push(RemoteEntry {
                name: item.file_name(),
                // Construit le chemin absolu en évitant les doubles slashes.
                path: format!("{}/{}", path.trim_end_matches('/'), item.file_name()),
                is_dir: meta.is_dir(),
                size: meta.size.unwrap_or(0),
                modified: meta.mtime.map(|t| t as u64),
                permissions: meta.permissions,
                owner_uid: meta.uid,
                group_gid: meta.gid,
            });
        }
        // Dossiers d'abord (pour ressembler à un explorateur standard).
        entries.sort_by(|a, b| match (a.is_dir, b.is_dir) {
            (true, false) => std::cmp::Ordering::Less,
            (false, true) => std::cmp::Ordering::Greater,
            _ => a.name.cmp(&b.name),
        });
        Ok(entries)
    }

    /// Télécharge un fichier distant vers le disque local.
    /// Retourne la taille en octets téléchargés.
    pub async fn download_file(&self, remote_path: &str, local_path: &PathBuf) -> Result<u64> {
        let data = self.session.read(remote_path).await?;
        let size = data.len() as u64;
        tokio::fs::write(local_path, data).await?;
        Ok(size)
    }

    /// Upload un fichier local vers le serveur distant.
    /// Retourne la taille en octets envoyés.
    pub async fn upload_file(&self, local_path: &PathBuf, remote_path: &str) -> Result<u64> {
        let data = tokio::fs::read(local_path).await?;
        let size = data.len() as u64;
        write_file(&self.session, remote_path, &data).await?;
        Ok(size)
    }

    /// Envoie une arborescence (voir `tree::plan_upload`) : dossiers créés d'abord (un
    /// dossier déjà présent n'est pas une erreur), puis les fichiers. Renvoie le nombre de
    /// fichiers envoyés et les erreurs, sans s'arrêter à la première.
    pub async fn upload_tree(&self, plan: &super::tree::UploadPlan) -> (usize, Vec<String>) {
        let mut errors = Vec::new();
        for dir in &plan.dirs {
            if let Err(e) = self.session.create_dir(dir).await {
                if !self.session.try_exists(dir).await.unwrap_or(false) {
                    errors.push(format!("{dir} : {e}"));
                }
            }
        }
        let mut sent = 0;
        for (local, remote) in &plan.files {
            match self.upload_file(local, remote).await {
                Ok(_) => sent += 1,
                Err(e) => errors.push(format!("{remote} : {e}")),
            }
        }
        (sent, errors)
    }

    /// Télécharge un dossier distant et tout son contenu dans `local` (créé au besoin).
    /// Les noms reçus ne peuvent pas sortir du dossier local ; profondeur bornée.
    pub async fn download_tree(&self, remote: &str, local: &std::path::Path) -> (usize, Vec<String>) {
        let mut errors = Vec::new();
        let mut received = 0;
        // Parcours en largeur sans récursion asynchrone : (dossier distant, dossier local, profondeur).
        let mut queue = vec![(remote.to_string(), local.to_path_buf(), 0usize)];
        while let Some((rdir, ldir, depth)) = queue.pop() {
            if let Err(e) = tokio::fs::create_dir_all(&ldir).await {
                errors.push(format!("{} : {e}", ldir.display()));
                continue;
            }
            let entries = match self.list_dir(&rdir).await {
                Ok(e) => e,
                Err(e) => {
                    errors.push(format!("{rdir} : {e}"));
                    continue;
                }
            };
            for entry in entries {
                let Some(target) = super::tree::local_child(&ldir, &entry.name) else { continue };
                if entry.is_dir {
                    if depth < super::tree::MAX_DEPTH {
                        queue.push((entry.path.clone(), target, depth + 1));
                    }
                } else {
                    match self.download_file(&entry.path, &target).await {
                        Ok(_) => received += 1,
                        Err(e) => errors.push(format!("{} : {e}", entry.path)),
                    }
                }
            }
        }
        (received, errors)
    }

    /// Crée un répertoire distant (équivalent de `mkdir`).
    pub async fn mkdir(&self, path: &str) -> Result<()> {
        self.session.create_dir(path).await?;
        Ok(())
    }

    /// Supprime un fichier distant (`rm`).
    pub async fn remove_file(&self, path: &str) -> Result<()> {
        self.session.remove_file(path).await?;
        Ok(())
    }

    /// Renomme ou déplace un fichier/dossier distant (`mv`).
    pub async fn rename(&self, from: &str, to: &str) -> Result<()> {
        self.session.rename(from, to).await?;
        Ok(())
    }

    /// Supprime un répertoire distant vide (`rmdir`).
    pub async fn remove_dir(&self, path: &str) -> Result<()> {
        self.session.remove_dir(path).await?;
        Ok(())
    }

    /// Crée un fichier distant vide.
    pub async fn create_empty_file(&self, path: &str) -> Result<()> {
        write_file(&self.session, path, &[]).await?;
        Ok(())
    }

    /// Retourne l'UID numérique de l'utilisateur courant en statant ".".
    /// Le répertoire courant SFTP appartient à l'utilisateur connecté.
    pub async fn get_current_uid(&self) -> Option<u32> {
        self.session.metadata(".").await.ok()?.uid
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use russh_sftp::protocol::{FileAttributes, Handle, Status, StatusCode};
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    /// Serveur SFTP en mémoire qui suit les règles d'OpenSSH : ouvrir sans CREATE un fichier
    /// absent échoue, TRUNCATE vide le fichier.
    #[derive(Clone, Default)]
    struct MemServer {
        files: Arc<Mutex<HashMap<String, Vec<u8>>>>,
        open: Arc<Mutex<HashMap<String, String>>>,
    }

    fn ok(id: u32) -> Status {
        Status { id, status_code: StatusCode::Ok, error_message: String::new(), language_tag: String::new() }
    }

    impl russh_sftp::server::Handler for MemServer {
        type Error = StatusCode;

        fn unimplemented(&self) -> Self::Error {
            StatusCode::OpUnsupported
        }

        async fn open(&mut self, id: u32, filename: String, pflags: OpenFlags, _: FileAttributes) -> Result<Handle, Self::Error> {
            let mut files = self.files.lock().unwrap();
            if !files.contains_key(&filename) {
                if !pflags.contains(OpenFlags::CREATE) {
                    return Err(StatusCode::NoSuchFile);
                }
                files.insert(filename.clone(), Vec::new());
            }
            if pflags.contains(OpenFlags::TRUNCATE) {
                files.insert(filename.clone(), Vec::new());
            }
            let handle = format!("h{id}");
            self.open.lock().unwrap().insert(handle.clone(), filename);
            Ok(Handle { id, handle })
        }

        async fn write(&mut self, id: u32, handle: String, offset: u64, data: Vec<u8>) -> Result<Status, Self::Error> {
            let name = self.open.lock().unwrap().get(&handle).cloned().ok_or(StatusCode::Failure)?;
            let mut files = self.files.lock().unwrap();
            let f = files.get_mut(&name).ok_or(StatusCode::Failure)?;
            let end = offset as usize + data.len();
            if f.len() < end {
                f.resize(end, 0);
            }
            f[offset as usize..end].copy_from_slice(&data);
            Ok(ok(id))
        }

        async fn close(&mut self, id: u32, handle: String) -> Result<Status, Self::Error> {
            self.open.lock().unwrap().remove(&handle);
            Ok(ok(id))
        }
    }

    #[tokio::test]
    async fn new_files_are_created_and_existing_ones_fully_replaced() {
        let server = MemServer::default();
        let (client_io, server_io) = tokio::io::duplex(1 << 16);
        russh_sftp::server::run(server_io, server.clone()).await;
        let session = SftpSession::new(client_io).await.unwrap();
        // Fichiers qui n'existent pas encore, y compris ceux qui commencent par un point.
        for name in ["/srv/.env", "/srv/.gitignore", "/srv/site.html", "/srv/ci.yml"] {
            write_file(&session, name, b"contenu").await.unwrap_or_else(|e| panic!("{name} : {e}"));
        }
        // Remplacer par un contenu plus court : rien de l'ancien ne reste.
        write_file(&session, "/srv/site.html", b"court").await.unwrap();
        let files = server.files.lock().unwrap();
        assert_eq!(files["/srv/.env"], b"contenu");
        assert_eq!(files["/srv/.gitignore"], b"contenu");
        assert_eq!(files["/srv/ci.yml"], b"contenu");
        assert_eq!(files["/srv/site.html"], b"court");
    }
}
