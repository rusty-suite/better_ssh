/// Gestion d'une session SSH asynchrone via russh.
/// L'architecture est basée sur deux canaux crossbeam :
///   - `cmd_tx` : l'UI envoie des commandes vers la task SSH (saisie, resize, disconnect)
///   - `event_rx` : la task SSH envoie des événements vers l'UI (données, statut)
/// Un canal mpsc dédié (`sftp_tx`) achemine les commandes SFTP vers la task SFTP.
/// Les tasks tokio tournent en arrière-plan et ne bloquent jamais le thread egui.
use anyhow::{Context, Result};
use async_trait::async_trait;
use crossbeam_channel::{Receiver, Sender};
use russh::client::{self};
use russh::keys::key::PublicKey;
use russh::{ChannelMsg, Disconnect};
use russh_sftp::client::SftpSession;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{timeout, Duration};

use crate::config::{AuthMethod, ConnectionProfile};
use crate::i18n::Lang;
use crate::ssh::known_hosts::{self, HostKeyStatus};
use crate::ssh::sftp::{RemoteEntry, SftpClient, TransferProgress};
use crate::ssh::target;

// ─── Commandes SFTP ───────────────────────────────────────────────────────────

/// Opérations SFTP demandées par l'UI à la task SFTP.
#[derive(Debug)]
pub enum SftpCommand {
    ListDir(String),
    Rename { from: String, to: String },
    Delete(String),
    DeleteDir(String),
    Mkdir(String),
    CreateFile(String),
    MovePaths { paths: Vec<String>, dest: String },
    Download { remote: String, local: std::path::PathBuf },
    /// Envoi d'une arborescence locale (dossiers recréés sur le serveur), sans question :
    /// les fichiers existants sont écrasés (choix déjà fait par l'utilisateur).
    UploadTree(super::tree::UploadPlan),
    /// Envoi après vérification : si des fichiers existent déjà, l'UI reçoit
    /// `SftpUploadConflicts` et demande quoi faire ; sinon l'envoi part directement.
    PrepareUpload(super::tree::UploadPlan),
    /// Téléchargement d'un dossier distant complet dans `local`.
    DownloadTree { remote: String, local: std::path::PathBuf },
}

// ─── Types de messages ────────────────────────────────────────────────────────

/// Commandes envoyées par l'UI vers la task SSH.
#[derive(Debug)]
pub enum SessionCommand {
    /// Octets saisis par l'utilisateur à transmettre au pseudo-terminal distant.
    SendInput(Vec<u8>),
    /// Nouveau redimensionnement du terminal (cols × rows en caractères).
    Resize { cols: u32, rows: u32 },
    /// Ferme proprement la session SSH.
    Disconnect,
    /// Upload d'un fichier via SFTP sur le serveur (contenu en mémoire).
    SftpUpload { content: Vec<u8>, remote_path: String },
}

/// Événements émis par la task SSH vers l'UI.
#[derive(Debug, Clone)]
pub enum SessionEvent {
    /// Connexion et authentification réussies.
    Connected,
    /// Données reçues du serveur (sortie terminal, stderr, etc.).
    Data(Vec<u8>),
    /// Session fermée normalement.
    Disconnected(EndReason),
    /// Erreur non-récupérable (connexion refusée, auth échouée…).
    Error(SessionError),
    /// Le processus distant a reçu un signal (nom du signal).
    Signal(String),
    /// Hôte inconnu : l'UI doit demander à l'utilisateur d'approuver l'empreinte.
    HostKeyPrompt(HostKeyPrompt),
    /// Résultat d'un listage de répertoire SFTP.
    SftpListing { path: String, entries: Vec<RemoteEntry> },
    /// Résultat d'une opération SFTP (rename, delete, mkdir, etc.).
    /// `msg` contient le détail technique de l'erreur (vide en cas de succès).
    SftpOpResult { op: SftpOp, ok: bool, msg: String },
    /// UID numérique de l'utilisateur connecté (déterminé au démarrage SFTP).
    SftpUid(u32),
    /// Dossier personnel de l'utilisateur (point de départ de l'explorateur, `~` du terminal).
    SftpHome(String),
    /// Avancement d'un envoi en cours (fichiers et octets).
    SftpProgress(TransferProgress),
    /// Envoi en attente : ces fichiers existent déjà sur le serveur (écraser, ignorer ou annuler).
    SftpUploadConflicts { plan: super::tree::UploadPlan, existing: Vec<String> },
}

// ─── Messages typés (traduits par l'UI) ───────────────────────────────────────
// Les tasks réseau ne connaissent pas la langue active : elles transmettent des
// valeurs typées que l'UI traduit à l'affichage (un changement de langue
// s'applique donc aussi aux messages suivants).

/// Raison de fin d'une session SSH, Telnet ou série.
#[derive(Debug, Clone)]
pub enum EndReason {
    /// Fermeture demandée depuis l'UI.
    ByUser,
    /// Le shell distant s'est terminé avec ce code de sortie.
    Exited(u32),
    /// Canal interrompu sans code de sortie (réseau perdu).
    Interrupted,
    /// Le serveur a fermé la connexion.
    ClosedByServer,
}

impl EndReason {
    pub fn text(&self, lang: &Lang) -> String {
        match self {
            Self::ByUser => lang.end_by_user.clone(),
            Self::Exited(code) => Lang::fmt_n(&lang.end_exit, *code as usize),
            Self::Interrupted => lang.end_interrupted.clone(),
            Self::ClosedByServer => lang.end_closed_by_server.clone(),
        }
    }
}

/// Étape de connexion en échec, attachée comme contexte `anyhow` typé :
/// `SessionError::from_anyhow` la retrouve pour afficher un message traduit.
#[derive(Debug, Clone, PartialEq)]
pub enum ConnectStep {
    EmptyHost,
    EmptyUser,
    /// Résolution du nom d'hôte impossible.
    Dns,
    Timeout,
    /// Rien n'écoute sur cet hôte/port (connexion refusée).
    Refused,
    Tcp,
    /// Négociation SSH impossible (aucun algorithme commun, ce n'est pas un serveur SSH).
    Handshake,
    /// La clé de l'hôte a changé : connexion refusée (attaque possible).
    HostKeyChanged { host: String, fingerprint: String, expected: String },
    /// L'utilisateur a refusé de faire confiance à la clé d'un hôte inconnu.
    HostKeyRefused,
    /// Profil « mot de passe » sans mot de passe.
    SecretMissing,
    KeyLoad,
    /// Clé chiffrée : phrase secrète absente ou fausse.
    KeyPassphrase,
    AgentNone,
    /// Refus du serveur ; `methods` = méthodes essayées, séparées par des virgules.
    AuthRejected { user: String, methods: String },
    OpenChannel,
    Pty,
    Shell,
    /// Port série introuvable, déjà utilisé par un autre programme ou réglage refusé.
    SerialOpen,
}

/// Texte anglais : utilisé uniquement dans les journaux.
impl std::fmt::Display for ConnectStep {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyHost => write!(f, "host is empty"),
            Self::EmptyUser => write!(f, "user name is empty"),
            Self::Dns => write!(f, "host name could not be resolved"),
            Self::Timeout => write!(f, "connection timed out"),
            Self::Refused => write!(f, "connection refused"),
            Self::Tcp => write!(f, "TCP connection failed"),
            Self::Handshake => write!(f, "SSH negotiation failed"),
            Self::HostKeyChanged { host, .. } => write!(f, "host key of {host} changed"),
            Self::HostKeyRefused => write!(f, "host key refused by the user"),
            Self::SecretMissing => write!(f, "no password provided"),
            Self::KeyLoad => write!(f, "could not load the private key"),
            Self::KeyPassphrase => write!(f, "private key passphrase missing or wrong"),
            Self::AgentNone => write!(f, "SSH agent unavailable or without keys"),
            Self::AuthRejected { methods, .. } => write!(f, "authentication rejected (tried: {methods})"),
            Self::OpenChannel => write!(f, "could not open the session channel"),
            Self::Pty => write!(f, "pseudo-terminal request refused"),
            Self::Shell => write!(f, "shell request refused"),
            Self::SerialOpen => write!(f, "could not open the serial port"),
        }
    }
}

impl std::error::Error for ConnectStep {}

impl ConnectStep {
    pub fn text(&self, lang: &Lang) -> String {
        match self {
            Self::EmptyHost => lang.err_host_empty.clone(),
            Self::EmptyUser => lang.err_user_empty.clone(),
            Self::Dns => lang.err_dns.clone(),
            Self::Timeout => lang.err_timeout.clone(),
            Self::Refused => lang.err_refused.clone(),
            Self::Tcp => lang.err_tcp.clone(),
            Self::Handshake => lang.err_handshake.clone(),
            Self::HostKeyChanged { host, fingerprint, expected } => Lang::fmt(
                &lang.err_host_key_changed,
                &[("host", host), ("new", fingerprint), ("old", expected)],
            ),
            Self::HostKeyRefused => lang.err_host_key_refused.clone(),
            Self::SecretMissing => lang.err_secret_missing.clone(),
            Self::KeyLoad => lang.err_key_load.clone(),
            Self::KeyPassphrase => lang.err_key_passphrase.clone(),
            Self::AgentNone => lang.err_agent_none.clone(),
            Self::AuthRejected { user, methods } => {
                Lang::fmt(&lang.err_auth_rejected, &[("name", user), ("methods", methods)])
            }
            Self::OpenChannel => lang.err_open_channel.clone(),
            Self::Pty => lang.err_pty.clone(),
            Self::Shell => lang.err_shell.clone(),
            Self::SerialOpen => lang.err_serial_open.clone(),
        }
    }
}

/// Erreur fatale d'une session : étape traduite + détail technique (bibliothèque).
#[derive(Debug, Clone)]
pub struct SessionError {
    pub step: Option<ConnectStep>,
    /// Cause racine (message de russh / du système), vide si l'étape suffit.
    pub detail: String,
}

impl SessionError {
    pub fn from_anyhow(err: &anyhow::Error) -> Self {
        // anyhow sait retrouver un contexte typé à n'importe quel niveau de la chaîne.
        let step = err.downcast_ref::<ConnectStep>().cloned();
        let root = err.root_cause().to_string();
        let detail = match &step {
            Some(s) if s.to_string() == root => String::new(),
            _ => root,
        };
        Self { step, detail }
    }

    pub fn text(&self, lang: &Lang) -> String {
        match (&self.step, self.detail.is_empty()) {
            (Some(step), true) => step.text(lang),
            (Some(step), false) => format!("{} ({})", step.text(lang), self.detail),
            (None, _) => self.detail.clone(),
        }
    }
}

/// Opération SFTP dont le résultat est notifié à l'UI.
#[derive(Debug, Clone)]
pub enum SftpOp {
    List(String),
    Rename,
    Delete,
    Rmdir,
    Mkdir,
    Create,
    Move(usize),
    Download,
    Upload(String),
    /// Envoi d'une arborescence : nombre de fichiers envoyés.
    UploadTree(usize),
    /// Téléchargement d'un dossier : nombre de fichiers reçus.
    DownloadTree(usize),
}

impl SftpOp {
    pub fn text(&self, lang: &Lang) -> String {
        match self {
            Self::List(path) => Lang::fmt(&lang.sftp_op_list, &[("path", path)]),
            Self::Rename => lang.sftp_op_rename.clone(),
            Self::Delete => lang.sftp_op_delete.clone(),
            Self::Rmdir => lang.sftp_op_rmdir.clone(),
            Self::Mkdir => lang.sftp_op_mkdir.clone(),
            Self::Create => lang.sftp_op_create.clone(),
            Self::Move(n) => Lang::fmt_n(&lang.sftp_op_move, *n),
            Self::Download => lang.sftp_op_download.clone(),
            Self::Upload(path) => Lang::fmt(&lang.sftp_op_upload, &[("path", path)]),
            Self::UploadTree(n) => Lang::fmt_n(&lang.sftp_op_upload_tree, *n),
            Self::DownloadTree(n) => Lang::fmt_n(&lang.sftp_op_download_tree, *n),
        }
    }
}

// ─── Vérification de la clé d'hôte ────────────────────────────────────────────

/// Délai laissé à l'utilisateur pour approuver une clé d'hôte inconnue.
const HOST_KEY_PROMPT_TIMEOUT: Duration = Duration::from_secs(180);

/// Réponse (oui/non) de l'UI à une demande d'approbation. Clonable car les événements
/// le sont ; seule la première réponse compte.
#[derive(Debug, Clone)]
pub struct HostKeyReply(Arc<Mutex<Option<oneshot::Sender<bool>>>>);

impl HostKeyReply {
    pub fn answer(&self, trust: bool) {
        if let Some(tx) = self.0.lock().ok().and_then(|mut g| g.take()) {
            let _ = tx.send(trust);
        }
    }
}

/// Demande d'approbation d'une clé d'hôte jamais vue (TOFU).
#[derive(Debug, Clone)]
pub struct HostKeyPrompt {
    pub host: String,
    pub port: u16,
    pub algo: String,
    /// Empreinte `SHA256:…`, au format affiché par OpenSSH.
    pub fingerprint: String,
    pub reply: HostKeyReply,
}

/// Nom d'algorithme stable : une clé RSA est signée en `rsa-sha2-*` selon la négociation,
/// mais c'est la même clé d'hôte (`ssh-rsa`).
fn key_algo(name: &str) -> &str {
    if name.starts_with("rsa-sha2-") { "ssh-rsa" } else { name }
}

/// Implémentation du trait `client::Handler` de russh.
/// Reçoit les événements de bas niveau du protocole SSH.
pub(crate) struct ClientHandler {
    host: String,
    port: u16,
    known_hosts: PathBuf,
    event_tx: Sender<SessionEvent>,
    /// Motif du refus de la clé d'hôte, lu par `establish` pour un message précis
    /// (la bibliothèque ne renvoie qu'une erreur générique « clé inconnue »).
    rejection: Arc<Mutex<Option<ConnectStep>>>,
}

impl ClientHandler {
    fn reject(&self, step: ConnectStep) {
        if let Ok(mut g) = self.rejection.lock() {
            *g = Some(step);
        }
    }
}

#[async_trait]
impl client::Handler for ClientHandler {
    type Error = anyhow::Error;

    /// Compare la clé du serveur à `known_hosts` : connue = ok ; changée = refus net ;
    /// inconnue = l'utilisateur décide (empreinte affichée), puis la clé est mémorisée.
    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKey,
    ) -> Result<bool, Self::Error> {
        let fingerprint = format!("SHA256:{}", server_public_key.fingerprint());
        let algo = key_algo(server_public_key.name()).to_string();
        log::info!("Clé d'hôte {} : {algo} {fingerprint}", known_hosts::label(&self.host, self.port));

        match known_hosts::check(&self.known_hosts, &self.host, self.port, &algo, &fingerprint) {
            HostKeyStatus::Known => Ok(true),
            HostKeyStatus::Changed { expected } => {
                log::warn!("Clé d'hôte modifiée pour {}", known_hosts::label(&self.host, self.port));
                self.reject(ConnectStep::HostKeyChanged {
                    host: known_hosts::label(&self.host, self.port),
                    fingerprint,
                    expected,
                });
                Ok(false)
            }
            HostKeyStatus::Unknown => {
                let (tx, rx) = oneshot::channel();
                let prompt = HostKeyPrompt {
                    host: self.host.clone(),
                    port: self.port,
                    algo: algo.clone(),
                    fingerprint: fingerprint.clone(),
                    reply: HostKeyReply(Arc::new(Mutex::new(Some(tx)))),
                };
                // UI disparue (onglet fermé) ou silence prolongé : on refuse, jamais d'acceptation implicite.
                let trusted = self.event_tx.send(SessionEvent::HostKeyPrompt(prompt)).is_ok()
                    && matches!(timeout(HOST_KEY_PROMPT_TIMEOUT, rx).await, Ok(Ok(true)));
                if trusted {
                    if let Err(e) =
                        known_hosts::remember(&self.known_hosts, &self.host, self.port, &algo, &fingerprint)
                    {
                        // Non bloquant : la connexion continue, la question sera reposée la prochaine fois.
                        log::warn!("known_hosts non enregistré : {e}");
                    }
                } else {
                    self.reject(ConnectStep::HostKeyRefused);
                }
                Ok(trusted)
            }
        }
    }
}

// ─── Session publique ─────────────────────────────────────────────────────────

/// Représente une session SSH active depuis le point de vue de l'UI.
/// Wrapping thread-safe des canaux de communication vers les tasks async.
pub struct SshSession {
    /// Canal pour envoyer des commandes PTY à la task SSH.
    pub cmd_tx: Sender<SessionCommand>,
    /// Canal pour recevoir les événements de la task SSH.
    pub event_rx: Receiver<SessionEvent>,
    /// Canal pour envoyer des commandes à la task SFTP.
    sftp_tx: mpsc::UnboundedSender<SftpCommand>,
    /// Opérations SFTP envoyées dont le résultat n'est pas encore revenu (voyant du logo).
    pending_sftp: Arc<AtomicUsize>,
}

impl SshSession {
    /// Démarre une session SSH en arrière-plan et retourne les handles de communication.
    /// `secret` = mot de passe (profil mot de passe) ou phrase secrète de la clé (profil clé).
    /// `size` = (colonnes, lignes) du terminal au moment de la connexion.
    pub fn connect(profile: ConnectionProfile, secret: Option<String>, size: (u32, u32)) -> Self {
        let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded::<SessionCommand>();
        let (event_tx, event_rx) = crossbeam_channel::unbounded::<SessionEvent>();
        let (sftp_tx, sftp_rx) = mpsc::unbounded_channel::<SftpCommand>();

        let pending_sftp = Arc::new(AtomicUsize::new(0));
        let etx = event_tx.clone();
        let pending = pending_sftp.clone();
        tokio::spawn(async move {
            if let Err(e) = run_session(profile, secret, size, cmd_rx, etx.clone(), sftp_rx, pending).await {
                log::warn!("Session SSH terminée en erreur : {e:#}");
                let _ = etx.send(SessionEvent::Error(SessionError::from_anyhow(&e)));
            }
        });

        Self { cmd_tx, event_rx, sftp_tx, pending_sftp }
    }

    /// true tant qu'une opération SFTP (listage, transfert…) attend sa réponse.
    pub fn sftp_busy(&self) -> bool {
        self.pending_sftp.load(Ordering::Relaxed) > 0
    }

    /// Envoie un upload (SFTP sur un canal dédié) en le comptant comme opération en cours.
    pub fn upload(&self, content: Vec<u8>, remote_path: String) {
        self.pending_sftp.fetch_add(1, Ordering::Relaxed);
        let _ = self.cmd_tx.send(SessionCommand::SftpUpload { content, remote_path });
    }

    /// Envoie des octets de saisie clavier vers le pseudo-terminal distant.
    pub fn send_input(&self, data: Vec<u8>) {
        let _ = self.cmd_tx.send(SessionCommand::SendInput(data));
    }

    /// Notifie le serveur d'un changement de taille du terminal.
    pub fn resize(&self, cols: u32, rows: u32) {
        let _ = self.cmd_tx.send(SessionCommand::Resize { cols, rows });
    }

    /// Demande la fermeture propre de la session.
    pub fn disconnect(&self) {
        let _ = self.cmd_tx.send(SessionCommand::Disconnect);
    }

    /// Tente de lire un événement sans bloquer (non-blocking).
    pub fn try_recv(&self) -> Option<SessionEvent> {
        self.event_rx.try_recv().ok()
    }

    /// Envoie une commande SFTP à la task SFTP (non-bloquant).
    pub fn send_sftp(&self, cmd: SftpCommand) {
        self.pending_sftp.fetch_add(1, Ordering::Relaxed);
        if self.sftp_tx.send(cmd).is_err() {
            self.pending_sftp.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

// ─── Boucle de session async ──────────────────────────────────────────────────

/// Boucle principale d'une session SSH. Tourne dans une tokio task.
/// 1. Établit la connexion TCP et négocie SSH
/// 2. Authentifie l'utilisateur
/// 3. Ouvre un canal PTY + shell
/// 4. Ouvre un canal SFTP (non-fatal si non supporté)
/// 5. Relaie les données bidirectionnellement jusqu'à la déconnexion
async fn run_session(
    profile: ConnectionProfile,
    secret: Option<String>,
    size: (u32, u32),
    cmd_rx: Receiver<SessionCommand>,
    event_tx: Sender<SessionEvent>,
    sftp_rx: mpsc::UnboundedReceiver<SftpCommand>,
    pending_sftp: Arc<AtomicUsize>,
) -> Result<()> {
    let session = establish(&profile, secret.as_deref(), &known_hosts::default_path(), &event_tx).await?;
    let mut channel = open_shell(&session, size).await?;

    let _ = event_tx.send(SessionEvent::Connected);

    // Ouvre un second canal pour le sous-système SFTP (non-fatal).
    // Les commandes SFTP envoyées avant que le canal soit prêt sont mises en attente
    // dans le canal mpsc et traitées dès que run_sftp_handler démarre.
    match open_sftp(&session).await {
        Some(sftp_client) => {
            let etx = event_tx.clone();
            let pending = pending_sftp.clone();
            tokio::spawn(async move {
                run_sftp_handler(sftp_client, sftp_rx, etx, pending).await;
            });
        }
        None => {
            // SFTP indisponible : on vide la file pour que le voyant d'activité ne reste pas allumé.
            let mut rx = sftp_rx;
            let pending = pending_sftp.clone();
            tokio::spawn(async move {
                while rx.recv().await.is_some() {
                    pending.fetch_sub(1, Ordering::Relaxed);
                }
            });
        }
    }

    // ── Boucle I/O bidirectionnelle ───────────────────────────────────────────
    // exit_code : rempli quand le serveur envoie ExitStatus avant Close.
    let mut exit_code: Option<u32> = None;

    loop {
        // Traite toutes les commandes en attente de l'UI (non-bloquant).
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                SessionCommand::SendInput(data) => {
                    channel.data(data.as_ref()).await?;
                }
                SessionCommand::Resize { cols, rows } => {
                    channel.window_change(cols, rows, 0, 0).await?;
                }
                SessionCommand::Disconnect => {
                    let _ = session
                        .disconnect(Disconnect::ByApplication, "Closed by user", "en")
                        .await;
                    let _ = event_tx.send(SessionEvent::Disconnected(EndReason::ByUser));
                    return Ok(());
                }
                SessionCommand::SftpUpload { content, remote_path } => {
                    // Ouvre un canal SFTP séparé sur la même session SSH (multiplexage).
                    let upload_result: Result<usize> = async {
                        let sftp_ch = session.channel_open_session().await?;
                        sftp_ch.request_subsystem(true, "sftp").await?;
                        let sftp = SftpSession::new(sftp_ch.into_stream()).await?;
                        super::sftp::write_file(&sftp, &remote_path, &content).await?;
                        Ok(content.len())
                    }
                    .await;
                    pending_sftp.fetch_sub(1, Ordering::Relaxed);
                    let _ = event_tx.send(match upload_result {
                        Ok(n) => {
                            log::info!("SFTP upload OK : {remote_path} ({n} octets)");
                            SessionEvent::SftpOpResult {
                                op: SftpOp::Upload(remote_path.clone()),
                                ok: true,
                                msg: String::new(),
                            }
                        }
                        Err(e) => SessionEvent::SftpOpResult {
                            op: SftpOp::Upload(remote_path.clone()),
                            ok: false,
                            msg: e.to_string(),
                        },
                    });
                }
            }
        }

        // Attend un message du serveur avec un timeout court pour rester réactif.
        match tokio::time::timeout(Duration::from_millis(20), channel.wait()).await {
            // Timeout : rien de nouveau, on reboucle pour vérifier les commandes UI.
            Err(_) => continue,

            // Le canal interne a été fermé (connexion réseau perdue ou russh interne).
            Ok(None) => {
                let reason = exit_code.map_or(EndReason::Interrupted, EndReason::Exited);
                let _ = event_tx.send(SessionEvent::Disconnected(reason));
                return Ok(());
            }

            Ok(Some(msg)) => match msg {
                ChannelMsg::Data { data } => {
                    let _ = event_tx.send(SessionEvent::Data(data.to_vec()));
                }
                ChannelMsg::ExtendedData { data, .. } => {
                    // stderr → affiché dans le terminal comme stdout.
                    let _ = event_tx.send(SessionEvent::Data(data.to_vec()));
                }
                // Le serveur indique que le processus shell s'est terminé.
                ChannelMsg::ExitStatus { exit_status } => {
                    exit_code = Some(exit_status);
                }
                ChannelMsg::ExitSignal { signal_name, .. } => {
                    let _ = event_tx.send(SessionEvent::Signal(format!("{signal_name:?}")));
                }
                // EOF = le serveur ne produira plus de données ; on attend Close.
                ChannelMsg::Eof => {}
                // Close = fermeture propre du canal SSH.
                ChannelMsg::Close => {
                    let reason = exit_code.map_or(EndReason::ClosedByServer, EndReason::Exited);
                    let _ = event_tx.send(SessionEvent::Disconnected(reason));
                    return Ok(());
                }
                _ => {}
            },
        }
    }
}

// ─── Gestionnaire SFTP async ──────────────────────────────────────────────────

/// Traite les commandes SFTP reçues via le canal mpsc et renvoie les résultats
/// via `event_tx`. S'arrête naturellement quand `sftp_tx` est abandonné
/// (session fermée → SshSession droppée).
async fn run_sftp_handler(
    client: SftpClient,
    mut sftp_rx: mpsc::UnboundedReceiver<SftpCommand>,
    event_tx: Sender<SessionEvent>,
    pending: Arc<AtomicUsize>,
) {
    // Détermine l'UID de l'utilisateur courant en statant "." (son répertoire home).
    if let Some(uid) = client.get_current_uid().await {
        let _ = event_tx.send(SessionEvent::SftpUid(uid));
    }
    if let Some(home) = client.home_dir().await {
        let _ = event_tx.send(SessionEvent::SftpHome(home));
    }

    while let Some(cmd) = sftp_rx.recv().await {
        // Décompté à la fin de chaque commande, succès ou échec.
        let _guard = PendingGuard(pending.clone());
        match cmd {
            SftpCommand::ListDir(path) => {
                log::debug!("SFTP list : {}", path);
                match client.list_dir(&path).await {
                    Ok(entries) => {
                        log::debug!("SFTP list OK : {} entrées dans {}", entries.len(), path);
                        let _ = event_tx.send(SessionEvent::SftpListing { path, entries });
                    }
                    Err(e) => {
                        log::warn!("SFTP list échoué : {} — {}", path, e);
                        let _ = event_tx.send(SessionEvent::SftpOpResult {
                            op: SftpOp::List(path.clone()),
                            ok: false,
                            msg: e.to_string(),
                        });
                    }
                }
            }
            SftpCommand::Rename { from, to } => {
                log::debug!("SFTP rename : {} → {}", from, to);
                let result = client.rename(&from, &to).await;
                if let Err(ref e) = result { log::warn!("SFTP rename échoué : {}", e); }
                let _ = event_tx.send(SessionEvent::SftpOpResult {
                    op: SftpOp::Rename,
                    ok: result.is_ok(),
                    msg: result.err().map(|e| e.to_string()).unwrap_or_default(),
                });
            }
            SftpCommand::Delete(path) => {
                log::debug!("SFTP delete : {}", path);
                let result = client.remove_file(&path).await;
                if let Err(ref e) = result { log::warn!("SFTP delete échoué : {}", e); }
                let _ = event_tx.send(SessionEvent::SftpOpResult {
                    op: SftpOp::Delete,
                    ok: result.is_ok(),
                    msg: result.err().map(|e| e.to_string()).unwrap_or_default(),
                });
            }
            SftpCommand::DeleteDir(path) => {
                log::debug!("SFTP rmdir : {}", path);
                let result = client.remove_dir(&path).await;
                if let Err(ref e) = result { log::warn!("SFTP rmdir échoué : {}", e); }
                let _ = event_tx.send(SessionEvent::SftpOpResult {
                    op: SftpOp::Rmdir,
                    ok: result.is_ok(),
                    msg: result.err().map(|e| e.to_string()).unwrap_or_default(),
                });
            }
            SftpCommand::Mkdir(path) => {
                log::debug!("SFTP mkdir : {}", path);
                let result = client.mkdir(&path).await;
                if let Err(ref e) = result { log::warn!("SFTP mkdir échoué : {}", e); }
                let _ = event_tx.send(SessionEvent::SftpOpResult {
                    op: SftpOp::Mkdir,
                    ok: result.is_ok(),
                    msg: result.err().map(|e| e.to_string()).unwrap_or_default(),
                });
            }
            SftpCommand::CreateFile(path) => {
                log::debug!("SFTP create : {}", path);
                let result = client.create_empty_file(&path).await;
                if let Err(ref e) = result { log::warn!("SFTP create échoué : {}", e); }
                let _ = event_tx.send(SessionEvent::SftpOpResult {
                    op: SftpOp::Create,
                    ok: result.is_ok(),
                    msg: result.err().map(|e| e.to_string()).unwrap_or_default(),
                });
            }
            SftpCommand::MovePaths { paths, dest } => {
                log::debug!("SFTP move : {} élément(s) → {}", paths.len(), dest);
                let mut errors = Vec::new();
                for path in &paths {
                    let filename = path.rsplit('/').next().unwrap_or(path.as_str());
                    let target = format!("{}/{}", dest.trim_end_matches('/'), filename);
                    if let Err(e) = client.rename(path, &target).await {
                        log::warn!("SFTP move échoué : {} → {} : {}", path, target, e);
                        errors.push(e.to_string());
                    }
                }
                let ok = errors.is_empty();
                let _ = event_tx.send(SessionEvent::SftpOpResult {
                    op: SftpOp::Move(paths.len()),
                    ok,
                    msg: errors.join("; "),
                });
            }
            SftpCommand::UploadTree(plan) => upload_with_progress(&client, &plan, &event_tx).await,
            SftpCommand::PrepareUpload(plan) => {
                let existing = client.existing_files(&plan).await;
                if existing.is_empty() {
                    upload_with_progress(&client, &plan, &event_tx).await;
                } else {
                    log::info!("SFTP envoi en attente : {} fichier(s) déjà présent(s)", existing.len());
                    let _ = event_tx.send(SessionEvent::SftpUploadConflicts { plan, existing });
                }
            }
            SftpCommand::DownloadTree { remote, local } => {
                let (received, errors) = client.download_tree(&remote, &local).await;
                log::info!("SFTP téléchargement de dossier : {received} fichier(s), {} erreur(s)", errors.len());
                let _ = event_tx.send(SessionEvent::SftpOpResult { op: SftpOp::DownloadTree(received), ok: errors.is_empty(), msg: errors.join("; ") });
            }
            SftpCommand::Download { remote, local } => {
                log::debug!("SFTP download : {} → {}", remote, local.display());
                let result = client.download_file(&remote, &local).await;
                if let Err(ref e) = result { log::warn!("SFTP download échoué : {}", e); }
                let _ = event_tx.send(SessionEvent::SftpOpResult {
                    op: SftpOp::Download,
                    ok: result.is_ok(),
                    msg: result.err().map(|e| e.to_string()).unwrap_or_default(),
                });
            }
        }
    }
}

/// Intervalle minimal entre deux événements de progression : l'UI se rafraîchit
/// sans être inondée par un message à chaque morceau de 256 Kio.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(80);

/// Envoie l'arborescence en transmettant la progression à l'UI, puis le résultat.
async fn upload_with_progress(client: &SftpClient, plan: &super::tree::UploadPlan, event_tx: &Sender<SessionEvent>) {
    let mut last: Option<std::time::Instant> = None;
    let mut files_done = usize::MAX;
    let (sent, errors) = client
        .upload_tree(plan, |p| {
            // Toujours à chaque fichier terminé ; entre deux, au plus toutes les 80 ms.
            if p.files_done != files_done || last.is_none_or(|t| t.elapsed() >= PROGRESS_INTERVAL) {
                files_done = p.files_done;
                last = Some(std::time::Instant::now());
                let _ = event_tx.send(SessionEvent::SftpProgress(p.clone()));
            }
        })
        .await;
    log::info!("SFTP envoi d'arborescence : {sent} fichier(s), {} erreur(s)", errors.len());
    let _ = event_tx.send(SessionEvent::SftpOpResult { op: SftpOp::UploadTree(sent), ok: errors.is_empty(), msg: errors.join("; ") });
}

/// Décrémente le compteur d'opérations SFTP en cours quand la commande est terminée.
struct PendingGuard(Arc<AtomicUsize>);

impl Drop for PendingGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Ouvre le sous-système SFTP sur un canal dédié ; `None` si le serveur ne le propose pas.
async fn open_sftp<H: client::Handler>(session: &client::Handle<H>) -> Option<SftpClient> {
    let ch = session.channel_open_session().await.map_err(|e| log::warn!("Canal SFTP : {e}")).ok()?;
    if ch.request_subsystem(true, "sftp").await.is_err() {
        log::warn!("Le serveur ne supporte pas le sous-système SFTP");
        return None;
    }
    match SftpSession::new(ch.into_stream()).await {
        Ok(s) => Some(SftpClient::new(s)),
        Err(e) => {
            log::warn!("Échec d'initialisation SFTP : {e}");
            None
        }
    }
}

// ─── Établissement de la connexion ────────────────────────────────────────────

/// Résolution DNS, TCP, négociation SSH, vérification de la clé d'hôte et
/// authentification. Retourne une session prête à ouvrir des canaux.
/// Chaque échec porte une `ConnectStep` précise (DNS, refus, délai, négociation…).
pub(crate) async fn establish(
    profile: &ConnectionProfile,
    secret: Option<&str>,
    known_hosts_path: &std::path::Path,
    event_tx: &Sender<SessionEvent>,
) -> Result<client::Handle<ClientHandler>> {
    use crate::ssh::auth::{authenticate, Credentials};
    use crate::ssh::target::{local_user, normalize, TargetError};

    // Cible nettoyée : espaces, `user@hôte`, `hôte:port`, IPv6 entre crochets…
    let tgt = normalize(&profile.host, profile.port, &profile.username, local_user().as_deref())
        .map_err(|e| match e {
            TargetError::EmptyHost => ConnectStep::EmptyHost,
            TargetError::EmptyUser => ConnectStep::EmptyUser,
        })?;
    let secret = secret.map(target::clean_secret);
    let addr_label = known_hosts::label(&tgt.host, tgt.port);
    let method_name = match &profile.auth_method {
        AuthMethod::Password => "password",
        AuthMethod::PublicKey { .. } => "publickey",
        AuthMethod::Agent => "agent",
    };
    log::info!("Connexion SSH → {addr_label} (méthode : {method_name})");

    // Configuration du client.
    // inactivity_timeout = None : russh ne coupe pas de son côté après N secondes d'idle.
    // keepalive : un paquet toutes les 30 s empêche le serveur de couper la session
    // (ClientAliveInterval) ; 3 réponses manquantes → déconnexion propre.
    // Algorithmes : les listes par défaut de russh (curve25519, ed25519, ecdsa, rsa-sha2-256/512,
    // chacha20-poly1305, aes-gcm/ctr, hmac-sha2-etm) correspondent à OpenSSH actuel ;
    // `ssh-rsa` (SHA-1) est volontairement absent.
    let config = Arc::new(client::Config {
        inactivity_timeout: None,
        keepalive_interval: Some(Duration::from_secs(30)),
        keepalive_max: 3,
        ..<_>::default()
    });

    let limit = Duration::from_secs(profile.connection_timeout_secs.max(1));
    let stream = timeout(limit, connect_tcp(&tgt.host, tgt.port))
        .await
        .map_err(|_| ConnectStep::Timeout)??;
    log::info!("TCP établi → {addr_label}");

    let rejection = Arc::new(Mutex::new(None));
    let handler = ClientHandler {
        host: tgt.host.clone(),
        port: tgt.port,
        known_hosts: known_hosts_path.to_path_buf(),
        event_tx: event_tx.clone(),
        rejection: rejection.clone(),
    };
    let mut session = match timeout(limit, client::connect_stream(config, stream, handler)).await {
        Err(_) => return Err(ConnectStep::Timeout.into()),
        Ok(Ok(s)) => s,
        Ok(Err(e)) => {
            // Clé d'hôte refusée : motif précis ; sinon erreur de négociation.
            let step = rejection.lock().ok().and_then(|mut g| g.take());
            return Err(match step {
                Some(step) => step.into(),
                None => e.context(ConnectStep::Handshake),
            });
        }
    };

    let cred = Credentials { user: &tgt.user, method: &profile.auth_method, secret: secret.as_deref() };
    if let Err(e) = authenticate(&mut session, &cred).await {
        log::warn!("Authentification échouée → {addr_label} : {e:#}");
        return Err(e);
    }
    log::info!("Authentifié → {addr_label}");
    Ok(session)
}

/// Résout le nom puis tente chaque adresse (IPv6 et IPv4) jusqu'à la première qui répond.
async fn connect_tcp(host: &str, port: u16) -> Result<tokio::net::TcpStream> {
    let addrs: Vec<std::net::SocketAddr> = tokio::net::lookup_host((host, port))
        .await
        .map_err(|e| anyhow::Error::new(e).context(ConnectStep::Dns))?
        .collect();
    if addrs.is_empty() {
        return Err(ConnectStep::Dns.into());
    }
    let mut last: Option<std::io::Error> = None;
    for addr in addrs {
        match tokio::net::TcpStream::connect(addr).await {
            Ok(s) => {
                let _ = s.set_nodelay(true); // latence de frappe : pas d'algorithme de Nagle
                return Ok(s);
            }
            Err(e) => last = Some(e),
        }
    }
    let e = last.expect("au moins une adresse essayée");
    let step = if e.kind() == std::io::ErrorKind::ConnectionRefused { ConnectStep::Refused } else { ConnectStep::Tcp };
    Err(anyhow::Error::new(e).context(step))
}

/// Ouvre le canal de session avec un PTY de la taille du terminal, puis le shell.
/// ECHO activé : le serveur gère l'écho en mode canonique.
pub(crate) async fn open_shell<H: client::Handler>(
    session: &client::Handle<H>,
    (cols, rows): (u32, u32),
) -> Result<russh::Channel<client::Msg>> {
    let channel = session.channel_open_session().await.context(ConnectStep::OpenChannel)?;
    channel
        .request_pty(true, "xterm-256color", cols.max(2), rows.max(2), 0, 0, &[(russh::Pty::ECHO, 1)])
        .await
        .context(ConnectStep::Pty)?;
    channel.request_shell(true).await.context(ConnectStep::Shell)?;
    Ok(channel)
}
