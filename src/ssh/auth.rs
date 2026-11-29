/// Authentification SSH : enchaîne les méthodes dans l'ordre utilisé par OpenSSH.
///
/// - Profil « mot de passe » : `keyboard-interactive`, puis `password` (voir la contrainte
///   de russh 0.45 dans `authenticate`).
///   Beaucoup de serveurs (Debian/Ubuntu avec PAM, images cloud) désactivent `password`
///   et n'acceptent que `keyboard-interactive` : sans ce repli, le mot de passe correct
///   était refusé sans explication.
/// - Profil « clé » : clé privée (déchiffrée avec la phrase secrète du coffre si besoin).
///   Une clé RSA est signée en `rsa-sha2-512` puis `rsa-sha2-256` : OpenSSH ≥ 8.8
///   refuse `ssh-rsa` (SHA-1).
/// - Profil « agent » : chaque identité de l'agent SSH tour à tour.
///
/// Les erreurs portent une étape typée (`ConnectStep`) que l'interface traduit.
use anyhow::{anyhow, Result};
use russh::client::{self, KeyboardInteractiveAuthResponse};
use russh::keys::key::{KeyPair, SignatureHash};
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncWrite};

use crate::config::AuthMethod;
use crate::ssh::session::ConnectStep;

/// Nombre maximal d'échanges `keyboard-interactive` (évite une boucle avec un serveur retors).
const MAX_KBDINT_ROUNDS: usize = 3;

/// Données nécessaires à l'authentification.
pub struct Credentials<'a> {
    pub user: &'a str,
    pub method: &'a AuthMethod,
    /// Mot de passe (profil mot de passe) ou phrase secrète de la clé (profil clé).
    pub secret: Option<&'a str>,
}

/// Méthodes déjà essayées : sert à construire le message de refus.
struct Attempts<'a> {
    user: &'a str,
    tried: Vec<&'static str>,
}

impl Attempts<'_> {
    fn rejected(&self) -> anyhow::Error {
        ConnectStep::AuthRejected { user: self.user.to_string(), methods: self.tried.join(", ") }.into()
    }

    /// Erreur de bibliothèque pendant une méthode : « plus aucune méthode utilisable
    /// côté serveur » est un refus, pas une panne technique.
    fn lib_error(&self, e: russh::Error) -> anyhow::Error {
        match e {
            russh::Error::NoAuthMethod => self.rejected(),
            other => other.into(),
        }
    }
}

/// Authentifie la session selon le profil. `Ok(())` = session authentifiée.
pub async fn authenticate<H: client::Handler>(
    session: &mut client::Handle<H>,
    cred: &Credentials<'_>,
) -> Result<()> {
    let mut at = Attempts { user: cred.user, tried: Vec::new() };
    let secret = cred.secret.filter(|s| !s.is_empty());

    match cred.method {
        AuthMethod::Password => {
            let Some(secret) = secret else { return Err(ConnectStep::SecretMissing.into()) };

            // `keyboard-interactive` d'abord (ordre d'OpenSSH), puis `password`.
            // Contrainte de russh 0.45 : une demande keyboard-interactive n'est traitée que si
            // c'est la PREMIÈRE demande d'authentification de la connexion (sinon la réponse du
            // serveur est ignorée et l'appel ne revient jamais). On ne peut donc pas envoyer
            // `none` ou `password` avant elle. Une demande refusée n'empêche pas la suivante.
            at.tried.push("keyboard-interactive");
            if keyboard_interactive(session, cred.user, secret).await.map_err(|e| at.lib_error(e))? {
                return Ok(());
            }
            at.tried.push("password");
            if session
                .authenticate_password(cred.user, secret)
                .await
                .map_err(|e| at.lib_error(e))?
            {
                return Ok(());
            }
            Err(at.rejected())
        }
        AuthMethod::PublicKey { identity_file } => {
            at.tried.push("publickey");
            let key = load_identity(identity_file, secret).await?;
            if publickey(session, cred.user, key).await.map_err(|e| at.lib_error(e))? {
                return Ok(());
            }
            Err(at.rejected())
        }
        AuthMethod::Agent => {
            at.tried.push("agent");
            if agent_auth(session, cred.user).await? {
                return Ok(());
            }
            Err(at.rejected())
        }
    }
}

/// Réponse automatique aux invites `keyboard-interactive` : le mot de passe est donné
/// aux invites masquées ; les invites avec écho (code, identifiant) restent vides.
async fn keyboard_interactive<H: client::Handler>(
    session: &mut client::Handle<H>,
    user: &str,
    secret: &str,
) -> Result<bool, russh::Error> {
    let mut resp = session.authenticate_keyboard_interactive_start(user, None).await?;
    let mut answered = false;
    for _ in 0..MAX_KBDINT_ROUNDS {
        match resp {
            KeyboardInteractiveAuthResponse::Success => return Ok(true),
            KeyboardInteractiveAuthResponse::Failure => return Ok(false),
            KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. } => {
                // Une seconde demande après avoir répondu = le serveur a refusé le mot de passe
                // (ou veut un second facteur que l'on ne sait pas fournir).
                if answered && !prompts.is_empty() {
                    return Ok(false);
                }
                answered |= !prompts.is_empty();
                let answers = prompts
                    .iter()
                    .map(|p| if p.echo { String::new() } else { secret.to_string() })
                    .collect();
                resp = session.authenticate_keyboard_interactive_respond(answers).await?;
            }
        }
    }
    Ok(false)
}

/// Authentification par clé ; une clé RSA est tentée en SHA-512 puis SHA-256.
async fn publickey<H: client::Handler>(
    session: &mut client::Handle<H>,
    user: &str,
    key: KeyPair,
) -> Result<bool, russh::Error> {
    let candidates: Vec<KeyPair> = if matches!(key, KeyPair::RSA { .. }) {
        [SignatureHash::SHA2_512, SignatureHash::SHA2_256]
            .into_iter()
            .filter_map(|h| key.with_signature_hash(h))
            .collect()
    } else {
        vec![key]
    };
    for k in candidates {
        if session.authenticate_publickey(user, Arc::new(k)).await? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Charge la clé du profil ; sans chemin, essaie les clés par défaut de `~/.ssh`.
async fn load_identity(identity_file: &str, passphrase: Option<&str>) -> Result<KeyPair> {
    let path = crate::ssh::target::clean(identity_file);
    let path = if path.is_empty() {
        crate::ssh::key_auth::default_key_paths()
            .into_iter()
            .find(|p| std::path::Path::new(p).is_file())
            .unwrap_or_default()
    } else {
        path
    };
    crate::ssh::key_auth::load_key(&path, passphrase).await.map_err(|e| {
        // Fichier illisible (absent, droits) : erreur de chargement. Sinon la clé a été lue
        // mais pas décodée : si elle est chiffrée, ou si une phrase secrète était fournie
        // (donc probablement fausse), c'est un problème de phrase secrète.
        let unreadable = e.root_cause().is::<std::io::Error>();
        let encrypted = matches!(
            e.root_cause().downcast_ref::<russh::keys::Error>(),
            Some(russh::keys::Error::KeyIsEncrypted)
        ) || std::fs::read_to_string(&path).is_ok_and(|t| t.contains("ENCRYPTED"));
        let step = if !unreadable && (encrypted || passphrase.is_some()) {
            ConnectStep::KeyPassphrase
        } else {
            ConnectStep::KeyLoad
        };
        e.context(step)
    })
}

// ─── Agent SSH ────────────────────────────────────────────────────────────────

/// Essaie chaque identité de l'agent. Erreur typée si l'agent est absent ou vide.
async fn agent_auth<H: client::Handler>(session: &mut client::Handle<H>, user: &str) -> Result<bool> {
    #[cfg(unix)]
    let agent = russh::keys::agent::client::AgentClient::connect_env()
        .await
        .map_err(|_| anyhow::Error::from(ConnectStep::AgentNone))?;
    #[cfg(windows)]
    let agent = {
        // Agent OpenSSH de Windows ; SSH_AUTH_SOCK peut désigner un autre tuyau nommé.
        let pipe = std::env::var("SSH_AUTH_SOCK")
            .ok()
            .filter(|p| p.starts_with(r"\\.\pipe\"))
            .unwrap_or_else(|| r"\\.\pipe\openssh-ssh-agent".to_string());
        let client = tokio::net::windows::named_pipe::ClientOptions::new()
            .open(pipe)
            .map_err(|_| anyhow::Error::from(ConnectStep::AgentNone))?;
        russh::keys::agent::client::AgentClient::connect(client)
    };
    agent_identities(session, user, agent).await
}

async fn agent_identities<H, S>(
    session: &mut client::Handle<H>,
    user: &str,
    mut agent: russh::keys::agent::client::AgentClient<S>,
) -> Result<bool>
where
    H: client::Handler,
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let identities = agent
        .request_identities()
        .await
        .map_err(|_| anyhow::Error::from(ConnectStep::AgentNone))?;
    if identities.is_empty() {
        return Err(ConnectStep::AgentNone.into());
    }
    for key in identities {
        let (back, result) = session.authenticate_future(user, key, agent).await;
        agent = back;
        if result.map_err(|e| anyhow!("{e:?}"))? {
            return Ok(true);
        }
    }
    Ok(false)
}
