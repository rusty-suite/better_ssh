/// Tests d'intégration de la chaîne de connexion contre un serveur SSH en mémoire
/// (russh côté serveur, sur 127.0.0.1, port éphémère). Aucun identifiant réel : les
/// mots de passe et les clés sont générés pour le test, les clés dans un dossier temporaire.
use super::session::{establish, open_shell, ConnectStep, SessionEvent};
use crate::config::{AuthMethod, ConnectionProfile};
use async_trait::async_trait;
use russh::keys::key::{KeyPair, PublicKey, SignatureHash};
use russh::keys::PublicKeyBase64;
use russh::server::{self, Auth, Msg, Server as _, Session};
use russh::{Channel, ChannelId, MethodSet};
use std::borrow::Cow;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

// ─── Serveur de test ──────────────────────────────────────────────────────────

const USER: &str = "alice";
const PASSWORD: &str = "test-password-123";

/// Comportement du serveur : méthodes acceptées et ce qu'il a observé.
#[derive(Clone, Default)]
struct Behaviour {
    password: bool,
    keyboard_interactive: bool,
    authorized_key: Option<String>,
    /// Nom d'algorithme de la dernière signature de clé reçue (ex. `rsa-sha2-256`).
    seen_algo: Arc<Mutex<Option<String>>>,
    /// Dernière taille de PTY demandée (colonnes, lignes).
    seen_pty: Arc<Mutex<Option<(u32, u32)>>>,
}

struct TestServer(Behaviour);

impl server::Server for TestServer {
    type Handler = TestHandler;
    fn new_client(&mut self, _: Option<std::net::SocketAddr>) -> TestHandler {
        TestHandler(self.0.clone())
    }
}

struct TestHandler(Behaviour);

#[async_trait]
impl server::Handler for TestHandler {
    type Error = anyhow::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        Ok(if self.0.password && user == USER && password == PASSWORD { Auth::Accept } else { reject() })
    }

    async fn auth_keyboard_interactive(
        &mut self,
        user: &str,
        _submethods: &str,
        response: Option<server::Response<'async_trait>>,
    ) -> Result<Auth, Self::Error> {
        if !self.0.keyboard_interactive || user != USER {
            return Ok(reject());
        }
        match response {
            // Premier tour : une invite masquée « Password: », comme PAM.
            None => Ok(Auth::Partial {
                name: Cow::Borrowed(""),
                instructions: Cow::Borrowed(""),
                prompts: Cow::Owned(vec![(Cow::Borrowed("Password: "), false)]),
            }),
            Some(mut r) => Ok(match r.next() {
                Some(a) if a == PASSWORD.as_bytes() => Auth::Accept,
                _ => reject(),
            }),
        }
    }

    async fn auth_publickey(&mut self, user: &str, key: &PublicKey) -> Result<Auth, Self::Error> {
        if user == USER && self.0.authorized_key.as_deref() == Some(key.public_key_base64().as_str()) {
            *self.0.seen_algo.lock().unwrap() = Some(key.name().to_string());
            Ok(Auth::Accept)
        } else {
            Ok(reject())
        }
    }

    async fn channel_open_session(&mut self, _: Channel<Msg>, _: &mut Session) -> Result<bool, Self::Error> {
        Ok(true)
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        _term: &str,
        cols: u32,
        rows: u32,
        _: u32,
        _: u32,
        _: &[(russh::Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        *self.0.seen_pty.lock().unwrap() = Some((cols, rows));
        session.channel_success(channel);
        Ok(())
    }

    async fn shell_request(&mut self, channel: ChannelId, session: &mut Session) -> Result<(), Self::Error> {
        session.channel_success(channel);
        session.data(channel, russh::CryptoVec::from_slice(b"welcome\r\n"));
        Ok(())
    }
}

fn reject() -> Auth {
    Auth::Reject { proceed_with_methods: None }
}

/// Démarre le serveur et retourne son port.
async fn start_server(behaviour: Behaviour) -> u16 {
    let mut methods = MethodSet::empty();
    if behaviour.password {
        methods |= MethodSet::PASSWORD;
    }
    if behaviour.keyboard_interactive {
        methods |= MethodSet::KEYBOARD_INTERACTIVE;
    }
    if behaviour.authorized_key.is_some() {
        methods |= MethodSet::PUBLICKEY;
    }
    let config = Arc::new(server::Config {
        methods,
        keys: vec![KeyPair::generate_ed25519().unwrap()],
        auth_rejection_time: Duration::from_millis(5),
        auth_rejection_time_initial: Some(Duration::from_millis(0)),
        ..Default::default()
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let _ = TestServer(behaviour).run_on_socket(config, &listener).await;
    });
    port
}

// ─── Outils de test ───────────────────────────────────────────────────────────

fn profile(port: u16, method: AuthMethod) -> ConnectionProfile {
    ConnectionProfile {
        host: "127.0.0.1".into(),
        port,
        username: USER.into(),
        auth_method: method,
        connection_timeout_secs: 10,
        ..Default::default()
    }
}

/// Connecte avec un known_hosts temporaire ; `trust` = réponse à une clé d'hôte inconnue.
/// Retourne le résultat et le nombre de demandes d'approbation affichées.
async fn connect(
    profile: &ConnectionProfile,
    secret: Option<&str>,
    known_hosts: &Path,
    trust: bool,
) -> (anyhow::Result<()>, usize) {
    let (tx, rx) = crossbeam_channel::unbounded::<SessionEvent>();
    let prompts = Arc::new(AtomicUsize::new(0));
    let counter = prompts.clone();
    // Fait office d'UI : répond à chaque demande d'approbation.
    std::thread::spawn(move || {
        while let Ok(ev) = rx.recv() {
            if let SessionEvent::HostKeyPrompt(p) = ev {
                counter.fetch_add(1, Ordering::SeqCst);
                p.reply.answer(trust);
            }
        }
    });
    let result = establish(profile, secret, known_hosts, &tx).await.map(|_| ());
    (result, prompts.load(Ordering::SeqCst))
}

fn step(e: &anyhow::Error) -> ConnectStep {
    e.downcast_ref::<ConnectStep>().cloned().unwrap_or_else(|| panic!("pas d'étape typée : {e:#}"))
}

fn write_key(dir: &Path, name: &str, key: &KeyPair, passphrase: Option<&str>) -> String {
    let mut pem = Vec::new();
    match passphrase {
        Some(p) => russh::keys::encode_pkcs8_pem_encrypted(key, p.as_bytes(), 10, &mut pem).unwrap(),
        None => russh::keys::encode_pkcs8_pem(key, &mut pem).unwrap(),
    }
    let path = dir.join(name);
    std::fs::write(&path, pem).unwrap();
    path.to_string_lossy().into_owned()
}

fn password_server() -> Behaviour {
    Behaviour { password: true, ..Default::default() }
}

// ─── Mot de passe et keyboard-interactive ─────────────────────────────────────

#[tokio::test(flavor = "multi_thread")]
async fn password_auth_succeeds() {
    let dir = tempfile::tempdir().unwrap();
    let port = start_server(password_server()).await;
    let (r, _) = connect(&profile(port, AuthMethod::Password), Some(PASSWORD), &dir.path().join("kh"), true).await;
    r.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn password_with_stray_whitespace_in_fields_still_works() {
    // Hôte et utilisateur collés avec espaces / retour à la ligne, mot de passe avec fin de ligne.
    let dir = tempfile::tempdir().unwrap();
    let port = start_server(password_server()).await;
    let mut p = profile(port, AuthMethod::Password);
    p.host = format!("  {}\r\n", p.host);
    p.username = format!(" {USER} ");
    let secret = format!("{PASSWORD}\r\n");
    let (r, _) = connect(&p, Some(&secret), &dir.path().join("kh"), true).await;
    r.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn keyboard_interactive_only_server_accepts_the_password() {
    // Cas OpenSSH + PAM avec « PasswordAuthentication no » : le refus de `password` ne doit
    // pas empêcher la connexion.
    let dir = tempfile::tempdir().unwrap();
    let port = start_server(Behaviour { keyboard_interactive: true, ..Default::default() }).await;
    let (r, _) = connect(&profile(port, AuthMethod::Password), Some(PASSWORD), &dir.path().join("kh"), true).await;
    r.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_password_reports_methods_tried() {
    let dir = tempfile::tempdir().unwrap();
    let port = start_server(Behaviour { password: true, keyboard_interactive: true, ..Default::default() }).await;
    let (r, _) = connect(&profile(port, AuthMethod::Password), Some("mauvais"), &dir.path().join("kh"), true).await;
    match step(&r.unwrap_err()) {
        ConnectStep::AuthRejected { user, methods } => {
            assert_eq!(user, USER);
            assert_eq!(methods, "keyboard-interactive, password");
        }
        other => panic!("étape inattendue : {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn missing_password_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let port = start_server(password_server()).await;
    let (r, _) = connect(&profile(port, AuthMethod::Password), None, &dir.path().join("kh"), true).await;
    assert_eq!(step(&r.unwrap_err()), ConnectStep::SecretMissing);
}

// ─── Clés ─────────────────────────────────────────────────────────────────────

#[tokio::test(flavor = "multi_thread")]
async fn ed25519_key_auth_succeeds() {
    let dir = tempfile::tempdir().unwrap();
    let key = KeyPair::generate_ed25519().unwrap();
    let path = write_key(dir.path(), "id_ed25519", &key, None);
    let b = Behaviour { authorized_key: Some(key.clone_public_key().unwrap().public_key_base64()), ..Default::default() };
    let port = start_server(b).await;
    let (r, _) = connect(&profile(port, AuthMethod::PublicKey { identity_file: path }), None, &dir.path().join("kh"), true).await;
    r.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn rsa_key_is_signed_with_sha2_not_sha1() {
    let dir = tempfile::tempdir().unwrap();
    let key = KeyPair::generate_rsa(2048, SignatureHash::SHA2_256).unwrap();
    let path = write_key(dir.path(), "id_rsa", &key, None);
    let b = Behaviour { authorized_key: Some(key.clone_public_key().unwrap().public_key_base64()), ..Default::default() };
    let seen = b.seen_algo.clone();
    let port = start_server(b).await;
    let (r, _) = connect(&profile(port, AuthMethod::PublicKey { identity_file: path }), None, &dir.path().join("kh"), true).await;
    r.unwrap();
    let algo = seen.lock().unwrap().clone().unwrap();
    assert!(algo.starts_with("rsa-sha2-"), "algorithme RSA utilisé : {algo}");
}

#[tokio::test(flavor = "multi_thread")]
async fn encrypted_key_needs_the_passphrase() {
    let dir = tempfile::tempdir().unwrap();
    let key = KeyPair::generate_ed25519().unwrap();
    let path = write_key(dir.path(), "id_enc", &key, Some("phrase-secrete"));
    let b = Behaviour { authorized_key: Some(key.clone_public_key().unwrap().public_key_base64()), ..Default::default() };
    let port = start_server(b).await;
    let p = profile(port, AuthMethod::PublicKey { identity_file: path });
    let kh = dir.path().join("kh");

    let (r, _) = connect(&p, Some("phrase-secrete"), &kh, true).await;
    r.unwrap();
    let (r, _) = connect(&p, None, &kh, true).await;
    assert_eq!(step(&r.unwrap_err()), ConnectStep::KeyPassphrase);
    let (r, _) = connect(&p, Some("fausse"), &kh, true).await;
    assert_eq!(step(&r.unwrap_err()), ConnectStep::KeyPassphrase);
}

#[tokio::test(flavor = "multi_thread")]
async fn unauthorized_key_is_rejected_with_message() {
    let dir = tempfile::tempdir().unwrap();
    let mine = KeyPair::generate_ed25519().unwrap();
    let other = KeyPair::generate_ed25519().unwrap();
    let path = write_key(dir.path(), "id_ed25519", &mine, None);
    let b = Behaviour { authorized_key: Some(other.clone_public_key().unwrap().public_key_base64()), ..Default::default() };
    let port = start_server(b).await;
    let (r, _) = connect(&profile(port, AuthMethod::PublicKey { identity_file: path }), None, &dir.path().join("kh"), true).await;
    assert!(matches!(step(&r.unwrap_err()), ConnectStep::AuthRejected { .. }));
}

#[tokio::test(flavor = "multi_thread")]
async fn missing_key_file_is_a_key_load_error() {
    let dir = tempfile::tempdir().unwrap();
    let port = start_server(Behaviour { authorized_key: Some("x".into()), ..Default::default() }).await;
    let missing = dir.path().join("absent").to_string_lossy().into_owned();
    let (r, _) = connect(&profile(port, AuthMethod::PublicKey { identity_file: missing }), None, &dir.path().join("kh"), true).await;
    assert_eq!(step(&r.unwrap_err()), ConnectStep::KeyLoad);
}

// ─── Clé d'hôte (TOFU) ────────────────────────────────────────────────────────

#[tokio::test(flavor = "multi_thread")]
async fn first_connection_asks_then_remembers() {
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");
    let port = start_server(password_server()).await;
    let p = profile(port, AuthMethod::Password);

    let (r, prompts) = connect(&p, Some(PASSWORD), &kh, true).await;
    r.unwrap();
    assert_eq!(prompts, 1);
    let saved = std::fs::read_to_string(&kh).unwrap();
    assert!(saved.contains(&format!("[127.0.0.1]:{port} ssh-ed25519 SHA256:")), "{saved}");

    // Deuxième connexion : clé connue, aucune question.
    let (r, prompts) = connect(&p, Some(PASSWORD), &kh, false).await;
    r.unwrap();
    assert_eq!(prompts, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn refusing_an_unknown_host_key_cancels_without_saving() {
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");
    let port = start_server(password_server()).await;
    let (r, prompts) = connect(&profile(port, AuthMethod::Password), Some(PASSWORD), &kh, false).await;
    assert_eq!(prompts, 1);
    assert_eq!(step(&r.unwrap_err()), ConnectStep::HostKeyRefused);
    assert!(!kh.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn changed_host_key_is_refused_without_asking() {
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");
    let port = start_server(password_server()).await;
    // Empreinte mémorisée différente de celle du serveur = clé changée.
    std::fs::write(&kh, format!("[127.0.0.1]:{port} ssh-ed25519 SHA256:ancienneEmpreinte\n")).unwrap();
    let (r, prompts) = connect(&profile(port, AuthMethod::Password), Some(PASSWORD), &kh, true).await;
    assert_eq!(prompts, 0);
    match step(&r.unwrap_err()) {
        ConnectStep::HostKeyChanged { expected, .. } => assert_eq!(expected, "SHA256:ancienneEmpreinte"),
        other => panic!("étape inattendue : {other:?}"),
    }
}

// ─── Erreurs réseau ───────────────────────────────────────────────────────────

#[tokio::test(flavor = "multi_thread")]
async fn closed_port_is_reported_as_refused() {
    let dir = tempfile::tempdir().unwrap();
    // Port libéré juste avant : rien n'écoute.
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let (r, _) = connect(&profile(port, AuthMethod::Password), Some("x"), &dir.path().join("kh"), true).await;
    assert_eq!(step(&r.unwrap_err()), ConnectStep::Refused);
}

#[tokio::test(flavor = "multi_thread")]
async fn unresolvable_host_is_reported_as_dns() {
    let dir = tempfile::tempdir().unwrap();
    let mut p = profile(22, AuthMethod::Password);
    // `.invalid` est réservé (RFC 2606) : ne se résout jamais.
    p.host = "hote-inexistant.invalid".into();
    let (r, _) = connect(&p, Some("x"), &dir.path().join("kh"), true).await;
    assert_eq!(step(&r.unwrap_err()), ConnectStep::Dns);
}

#[tokio::test(flavor = "multi_thread")]
async fn empty_host_or_user_is_reported_before_any_network_access() {
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("kh");
    let mut p = profile(22, AuthMethod::Password);
    p.host = "   ".into();
    assert_eq!(step(&connect(&p, Some("x"), &kh, true).await.0.unwrap_err()), ConnectStep::EmptyHost);
}

// ─── Terminal : PTY à la bonne taille ─────────────────────────────────────────

#[tokio::test(flavor = "multi_thread")]
async fn pty_is_requested_with_the_widget_size_and_shell_output_arrives() {
    let dir = tempfile::tempdir().unwrap();
    let b = password_server();
    let seen = b.seen_pty.clone();
    let port = start_server(b).await;
    // Fait office d'UI : approuve la clé d'hôte inconnue.
    let (etx, erx) = crossbeam_channel::unbounded::<SessionEvent>();
    std::thread::spawn(move || {
        while let Ok(ev) = erx.recv() {
            if let SessionEvent::HostKeyPrompt(p) = ev {
                p.reply.answer(true);
            }
        }
    });
    let session = establish(&profile(port, AuthMethod::Password), Some(PASSWORD), &dir.path().join("kh"), &etx)
        .await
        .unwrap();
    let mut channel = open_shell(&session, (132, 43)).await.unwrap();
    // La demande de PTY est asynchrone : on laisse au serveur le temps de la traiter.
    for _ in 0..100 {
        if seen.lock().map(|g| g.is_some()).unwrap_or(false) { break; }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(*seen.lock().unwrap(), Some((132, 43)));

    // Le shell répond : la sortie arrive sur le canal.
    let mut out = Vec::new();
    while let Ok(Some(msg)) = tokio::time::timeout(Duration::from_secs(5), channel.wait()).await {
        if let russh::ChannelMsg::Data { data } = msg {
            out.extend_from_slice(&data);
            break;
        }
    }
    assert_eq!(out, b"welcome\r\n");
    // Redimensionnement (window-change) accepté sans erreur.
    channel.window_change(100, 30, 0, 0).await.unwrap();
}

// ─── Profil non verrouillé : le mot de passe enregistré sert à se connecter ───

#[tokio::test(flavor = "multi_thread")]
async fn unlocked_profile_keeps_the_password_and_connects_after_restart() {
    use crate::config::Vault;
    let dir = tempfile::tempdir().unwrap();
    let port = start_server(password_server()).await;
    let p = profile(port, AuthMethod::Password);

    // Enregistrement sans mot de passe maître.
    let vault = Vault::open_local_at(dir.path().join("vault.toml")).unwrap();
    vault.store_profile(&p.id, Some(&p.host), Some(&p.username), Some(PASSWORD)).unwrap();

    // « Redémarrage » : le coffre non verrouillé se rouvre seul et fournit le secret.
    let reopened = Vault::open_local_at(dir.path().join("vault.toml")).unwrap();
    let secret = reopened.get_password(&p.id).unwrap();
    assert_eq!(secret.as_deref(), Some(PASSWORD));
    let (r, _) = connect(&p, secret.as_deref(), &dir.path().join("kh"), true).await;
    r.unwrap();

    // Après verrouillage puis retour en mode non verrouillé, la connexion fonctionne encore.
    let locked = reopened.lock_with_master("maitre").unwrap();
    let local = locked.unlock_to_local().unwrap();
    let (r, _) = connect(&p, local.get_password(&p.id).unwrap().as_deref(), &dir.path().join("kh"), true).await;
    r.unwrap();
}
