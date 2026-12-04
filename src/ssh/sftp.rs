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
    write_file_with(session, path, data, |_| {}).await
}

/// Taille des morceaux écrits : assez petite pour une progression fluide sur un gros
/// fichier, assez grande pour ne pas ralentir le transfert.
const WRITE_CHUNK: usize = 256 * 1024;

/// Comme [`write_file`], en signalant chaque morceau écrit (octets) pour la progression.
pub async fn write_file_with(session: &SftpSession, path: &str, data: &[u8], mut on_chunk: impl FnMut(u64)) -> Result<()> {
    let mut file = session.open_with_flags(path, OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE).await?;
    for chunk in data.chunks(WRITE_CHUNK) {
        file.write_all(chunk).await?;
        on_chunk(chunk.len() as u64);
    }
    // Fermeture explicite : le serveur confirme que tout est écrit avant le message « envoyé ».
    file.shutdown().await?;
    Ok(())
}

/// Avancement d'un envoi, transmis à l'UI pendant le transfert (barre animée).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TransferProgress {
    pub files_done: usize,
    pub files_total: usize,
    pub bytes_done: u64,
    pub bytes_total: u64,
    /// Chemin distant du fichier en cours ; vide pendant la vérification préalable.
    pub current: String,
}

impl TransferProgress {
    /// Avant le premier octet (vérification des fichiers existants).
    pub fn preparing(files_total: usize) -> Self {
        Self { files_total, ..Self::default() }
    }

    /// Fraction envoyée (0..=1), en octets ; en fichiers si tous sont vides.
    pub fn fraction(&self) -> f32 {
        if self.bytes_total > 0 {
            (self.bytes_done as f64 / self.bytes_total as f64).clamp(0.0, 1.0) as f32
        } else if self.files_total > 0 {
            self.files_done as f32 / self.files_total as f32
        } else {
            0.0
        }
    }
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

    /// Fichiers de l'envoi qui existent déjà sur le serveur (chemins distants), pour demander
    /// s'il faut les écraser. Un dossier absent n'est pas fouillé : rien dessous n'existe.
    pub async fn existing_files(&self, plan: &super::tree::UploadPlan) -> Vec<String> {
        use super::tree::is_under;
        let mut missing: Vec<&str> = Vec::new();
        for dir in &plan.dirs {
            // Parents d'abord : un enfant d'un dossier absent est absent lui aussi.
            if missing.iter().any(|m| is_under(dir, m)) || !self.session.try_exists(dir).await.unwrap_or(false) {
                missing.push(dir);
            }
        }
        let mut existing = Vec::new();
        for (_, remote) in &plan.files {
            if missing.iter().any(|m| is_under(remote, m)) {
                continue;
            }
            if self.session.try_exists(remote).await.unwrap_or(false) {
                existing.push(remote.clone());
            }
        }
        existing
    }

    /// Envoie une arborescence (voir `tree::plan_upload`) : dossiers créés d'abord (un
    /// dossier déjà présent n'est pas une erreur), puis les fichiers. Renvoie le nombre de
    /// fichiers envoyés et les erreurs, sans s'arrêter à la première. `progress` est appelé
    /// à chaque morceau écrit et à chaque fichier terminé.
    pub async fn upload_tree(&self, plan: &super::tree::UploadPlan, mut progress: impl FnMut(&TransferProgress)) -> (usize, Vec<String>) {
        let mut errors = Vec::new();
        for dir in &plan.dirs {
            if let Err(e) = self.session.create_dir(dir).await {
                if !self.session.try_exists(dir).await.unwrap_or(false) {
                    errors.push(format!("{dir} : {e}"));
                }
            }
        }
        let mut p = TransferProgress {
            files_total: plan.files.len(),
            bytes_total: plan.files.iter().filter_map(|(l, _)| std::fs::metadata(l).ok()).map(|m| m.len()).sum(),
            ..TransferProgress::default()
        };
        let mut sent = 0;
        for (local, remote) in &plan.files {
            let start = p.bytes_done;
            p.current = remote.clone();
            progress(&p);
            let result = match tokio::fs::read(local).await {
                Ok(data) => {
                    let size = data.len() as u64;
                    let r = write_file_with(&self.session, remote, &data, |n| {
                        p.bytes_done += n;
                        progress(&p);
                    })
                    .await;
                    // Échec en cours de route : la barre avance quand même de tout le fichier.
                    p.bytes_done = start + size;
                    r
                }
                Err(e) => Err(e.into()),
            };
            match result {
                Ok(()) => sent += 1,
                Err(e) => errors.push(format!("{remote} : {e}")),
            }
            p.files_done += 1;
            progress(&p);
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

    /// Dossier personnel de l'utilisateur (« . » résolu par le serveur au départ de SFTP).
    pub async fn home_dir(&self) -> Option<String> {
        self.session.canonicalize(".").await.ok().filter(|p| p.starts_with('/'))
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

        async fn stat(&mut self, id: u32, path: String) -> Result<russh_sftp::protocol::Attrs, Self::Error> {
            let files = self.files.lock().unwrap();
            let is_dir = files.keys().any(|f| f.starts_with(&format!("{path}/")));
            if !files.contains_key(&path) && !is_dir {
                return Err(StatusCode::NoSuchFile);
            }
            let mut attrs = FileAttributes::default();
            attrs.set_dir(is_dir);
            Ok(russh_sftp::protocol::Attrs { id, attrs })
        }

        async fn lstat(&mut self, id: u32, path: String) -> Result<russh_sftp::protocol::Attrs, Self::Error> {
            self.stat(id, path).await
        }

        async fn mkdir(&mut self, id: u32, _path: String, _attrs: FileAttributes) -> Result<Status, Self::Error> {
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

    #[tokio::test]
    async fn existing_files_are_detected_and_progress_reaches_the_end() {
        use crate::ssh::tree::UploadPlan;
        let server = MemServer::default();
        server.files.lock().unwrap().insert("/srv/site/.env".into(), b"ancien".to_vec());
        let (client_io, server_io) = tokio::io::duplex(1 << 16);
        russh_sftp::server::run(server_io, server.clone()).await;
        let client = SftpClient::new(SftpSession::new(client_io).await.unwrap());

        let dir = std::env::temp_dir().join(format!("bssh_conflict_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b, c) = (dir.join("index.html"), dir.join(".env"), dir.join("note.txt"));
        std::fs::write(&a, vec![b'x'; 600 * 1024]).unwrap();
        std::fs::write(&b, b"nouveau").unwrap();
        std::fs::write(&c, b"n").unwrap();
        let plan = UploadPlan {
            dirs: vec!["/srv/site".into(), "/srv/neuf".into()],
            files: vec![
                (a, "/srv/site/index.html".into()),
                (b, "/srv/site/.env".into()),
                // Dossier absent : pas interrogé, jamais signalé comme existant.
                (c, "/srv/neuf/note.txt".into()),
            ],
        };
        assert_eq!(client.existing_files(&plan).await, ["/srv/site/.env"]);

        let mut seen = Vec::new();
        let (sent, errors) = client.upload_tree(&plan, |p| seen.push(p.clone())).await;
        assert_eq!((sent, errors.len()), (3, 0), "{errors:?}");
        let last = seen.last().unwrap();
        assert_eq!((last.files_done, last.files_total), (3, 3));
        assert_eq!(last.bytes_done, last.bytes_total);
        assert_eq!(last.fraction(), 1.0);
        // Gros fichier écrit en plusieurs morceaux : la barre avance pendant son envoi.
        assert!(seen.iter().filter(|p| p.current == "/srv/site/index.html" && p.files_done == 0).count() >= 3);
        assert_eq!(server.files.lock().unwrap()["/srv/site/.env"], b"nouveau");
        let _ = std::fs::remove_dir_all(dir);
    }
}
