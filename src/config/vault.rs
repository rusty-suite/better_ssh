/// Vault chiffré pour les secrets SSH (mot de passe, hôte, nom d'utilisateur).
///
/// # Format v2 (actuel)
/// - Dérivation de clé : **Argon2id** (m=32 MiB, t=2, p=1) avec sel 128 bits aléatoire.
///   La dérivation s'exécute **une seule fois** au déverrouillage (~50-100 ms).
/// - Chiffrement : **ChaCha20-Poly1305** avec nonce 96 bits aléatoire par message.
///   Chaque chiffrement/déchiffrement est ensuite instantané.
/// - Vérification de clé : tentative de déchiffrement d'un jeton connu (`key_verify`).
///   Aucun hash non salé → pas de table arc-en-ciel possible.
/// - Stockage : vault.toml (texte TOML, champs encodés en base64).
///
/// # Format v1 (legacy, age)
/// - Migré automatiquement vers v2 au premier déverrouillage.
/// - Le code age est conservé uniquement pour cette migration.
use anyhow::{bail, Context, Result};
use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::{
    aead::{Aead, KeyInit},
    ChaCha20Poly1305, Key, Nonce,
};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::Read;

use super::AppConfig;

// ─── Constante de vérification ────────────────────────────────────────────────

const KEY_VERIFY_TOKEN: &str = "betterssh-vault-v2";

// ─── Structures de données persistées ────────────────────────────────────────

#[derive(Debug, Default, Serialize, Deserialize)]
struct VaultEntry {
    #[serde(skip_serializing_if = "Option::is_none")]
    address: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    username: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    password: Option<String>,
    /// Historique de commandes : JSON de Vec<String> chiffré (20 max, plus récent en tête).
    #[serde(skip_serializing_if = "Option::is_none")]
    history: Option<String>,
}

impl VaultEntry {
    fn is_empty(&self) -> bool {
        self.address.is_none()
            && self.username.is_none()
            && self.password.is_none()
            && self.history.is_none()
    }
}

/// Contenu de vault.toml.
#[derive(Debug, Default, Serialize, Deserialize)]
struct VaultData {
    /// Version du format : 2 = ChaCha20+Argon2id (actuel), absent/1 = age (legacy).
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<u32>,
    /// Sel Argon2id (16 octets encodés base64). Absent = format v1.
    #[serde(skip_serializing_if = "Option::is_none")]
    kdf_salt: Option<String>,
    /// Jeton de vérification : ChaCha20-Poly1305(key, KEY_VERIFY_TOKEN) en base64.
    /// Permet de valider la clé sans stocker de hash non salé.
    #[serde(skip_serializing_if = "Option::is_none")]
    key_verify: Option<String>,
    /// Champ legacy (SHA-256 non salé du mot de passe, format v1). Supprimé à la migration.
    #[serde(skip_serializing_if = "Option::is_none")]
    key_hash: Option<String>,
    /// Mode de stockage : `"local"` = profil non verrouillé (clé liée à l'utilisateur,
    /// sans mot de passe maître). Absent = verrouillé par mot de passe maître.
    #[serde(skip_serializing_if = "Option::is_none")]
    mode: Option<String>,
    entries: HashMap<String, VaultEntry>,
}

/// Valeur de `VaultData::mode` pour le profil non verrouillé.
const MODE_LOCAL: &str = "local";

/// Mode de stockage des secrets constaté sur le disque.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultMode {
    /// Aucun coffre encore (ou vide sans mot de passe maître) : le mode non verrouillé s'applique.
    Fresh,
    /// Profil non verrouillé : secrets chiffrés par la clé locale de l'utilisateur.
    Local,
    /// Coffre protégé par un mot de passe maître.
    Locked,
}

// ─── Résultat de vérification de clé ─────────────────────────────────────────

pub enum MasterKeyCheck {
    /// Clé correcte (déchiffrement du jeton réussi).
    Ok,
    /// Clé incorrecte (déchiffrement échoué).
    Wrong,
    /// Vault vierge ou ancien sans jeton → autorisé sans vérification.
    Unknown,
}

// ─── API publique ─────────────────────────────────────────────────────────────

/// Gère le chiffrement/déchiffrement des secrets SSH avec une clé maître.
///
/// La clé symétrique 256 bits est dérivée par Argon2id une seule fois
/// à la construction, puis utilisée pour toutes les opérations (instantanées).
#[derive(Clone)]
pub struct Vault {
    path: std::path::PathBuf,
    /// Sel KDF (128 bits). Chargé depuis vault.toml ou généré à la première utilisation.
    salt: [u8; 16],
    /// Clé ChaCha20-Poly1305 dérivée (256 bits). Jamais persistée sur disque.
    key: [u8; 32],
    /// Passphrase conservée uniquement pour la migration v1→v2 (déchiffrement age).
    passphrase: String,
    /// true = profil non verrouillé (clé locale, pas de mot de passe maître).
    local: bool,
}

impl Vault {
    /// Crée un Vault et dérive la clé depuis la passphrase + sel.
    ///
    /// Si vault.toml existe avec un `kdf_salt`, ce sel est réutilisé.
    /// Sinon un nouveau sel aléatoire est généré (stocké à la première écriture).
    ///
    /// **Coût unique** : Argon2id ~50-100 ms. Toutes les opérations suivantes
    /// (chiffrement, déchiffrement) sont instantanées (ChaCha20-Poly1305).
    pub fn new(master_key: impl Into<String>) -> Self {
        Self::at(AppConfig::config_dir().join("vault.toml"), master_key)
    }

    /// Comme `new`, avec un chemin explicite (tests, outils).
    pub fn at(path: std::path::PathBuf, master_key: impl Into<String>) -> Self {
        let passphrase: String = master_key.into();
        let salt = load_salt_from_file(&path).unwrap_or_else(|| {
            let mut s = [0u8; 16];
            rand::thread_rng().fill_bytes(&mut s);
            s
        });

        let key = derive_key(&passphrase, &salt);
        Self { path, salt, key, passphrase, local: false }
    }

    /// Mode de stockage du coffre par défaut (voir `mode_at`).
    pub fn mode() -> VaultMode {
        Self::mode_at(&AppConfig::config_dir().join("vault.toml"))
    }

    /// Détermine le mode d'un fichier de coffre. Un fichier illisible est traité comme
    /// verrouillé (prudence : on ne le remplace jamais par un coffre vierge).
    pub fn mode_at(path: &std::path::Path) -> VaultMode {
        let Ok(text) = std::fs::read_to_string(path) else { return VaultMode::Fresh };
        let Ok(data) = toml::from_str::<VaultData>(&text) else { return VaultMode::Locked };
        if data.mode.as_deref() == Some(MODE_LOCAL) {
            VaultMode::Local
        } else if data.kdf_salt.is_some()
            || data.key_verify.is_some()
            || data.key_hash.is_some()
            || !data.entries.is_empty()
        {
            VaultMode::Locked
        } else {
            VaultMode::Fresh
        }
    }

    /// Ouvre le coffre en mode non verrouillé (sans mot de passe maître).
    pub fn open_local() -> Result<Self> {
        Self::open_local_at(AppConfig::config_dir().join("vault.toml"))
    }

    pub fn open_local_at(path: std::path::PathBuf) -> Result<Self> {
        if Self::mode_at(&path) == VaultMode::Locked {
            bail!("le coffre est protégé par un mot de passe maître");
        }
        let dir = path.parent().context("dossier du coffre")?;
        let key = super::local_key::load_or_create(dir)?;
        let salt = load_salt_from_file(&path).unwrap_or_else(|| {
            let mut s = [0u8; 16];
            rand::thread_rng().fill_bytes(&mut s);
            s
        });
        Ok(Self { path, salt, key, passphrase: String::new(), local: true })
    }

    /// true si ce coffre est en mode non verrouillé.
    pub fn is_local(&self) -> bool {
        self.local
    }

    /// Passe du mode non verrouillé au mode verrouillé : tous les secrets sont rechiffrés
    /// avec le mot de passe maître. Sans perte : copie `vault.toml.bak-avant-mdp-maitre`
    /// conservée, et rien n'est écrit si un champ ne se déchiffre pas.
    pub fn lock_with_master(&self, master: &str) -> Result<Vault> {
        if !self.local {
            bail!("le coffre est déjà verrouillé");
        }
        let mut new = Vault::at(self.path.clone(), master);
        // Nouveau sel : le coffre verrouillé n'a rien à voir avec l'ancien.
        rand::thread_rng().fill_bytes(&mut new.salt);
        new.key = derive_key(master, &new.salt);
        self.reencrypt_into(&new, "avant-mdp-maitre")?;
        Ok(new)
    }

    /// Opération inverse : retire le mot de passe maître (profil non verrouillé).
    pub fn unlock_to_local(&self) -> Result<Vault> {
        if self.local {
            bail!("le coffre est déjà non verrouillé");
        }
        let dir = self.path.parent().context("dossier du coffre")?;
        let mut new = Vault::at(self.path.clone(), "");
        new.key = super::local_key::load_or_create(dir)?;
        new.local = true;
        self.reencrypt_into(&new, "avant-profil-non-verrouille")?;
        Ok(new)
    }

    /// Relit tout, déchiffre avec `self`, rechiffre avec `target` puis écrit. Le fichier
    /// d'origine est copié une fois (`<nom>.bak-<étiquette>`) avant la première réécriture.
    fn reencrypt_into(&self, target: &Vault, backup_label: &str) -> Result<()> {
        let data = self.load_data()?;
        let mut entries = HashMap::new();
        for (id, e) in &data.entries {
            entries.insert(id.clone(), VaultEntry {
                address:  self.reenc(target, e.address.as_deref())?,
                username: self.reenc(target, e.username.as_deref())?,
                password: self.reenc(target, e.password.as_deref())?,
                history:  self.reenc(target, e.history.as_deref())?,
            });
        }
        super::safe_io::backup_once(&self.path, backup_label);
        let mut out = VaultData { entries, ..Default::default() };
        target.save_data(&mut out)
    }

    fn reenc(&self, target: &Vault, enc: Option<&str>) -> Result<Option<String>> {
        match enc {
            None => Ok(None),
            Some(e) => Ok(Some(target.encrypt(&self.decrypt(e)?)?)),
        }
    }

    // ─── Vérification de clé maître ──────────────────────────────────────────

    /// Vérifie la clé maître en tentant de déchiffrer le jeton de vérification.
    /// - `Ok`      → déchiffrement réussi (clé correcte).
    /// - `Wrong`   → déchiffrement échoué (clé incorrecte).
    /// - `Unknown` → pas encore de jeton (vault vierge ou ancien sans hash).
    pub fn master_key_ok(&self) -> Result<MasterKeyCheck> {
        if self.local {
            return Ok(MasterKeyCheck::Ok);
        }
        let data = self.load_data()?;

        // Format v2 : vérifie via key_verify (pas de hash non salé → résistant aux rainbow tables).
        if data.version == Some(2) || data.kdf_salt.is_some() {
            return match &data.key_verify {
                None => {
                    log::info!("Vault v2 sans jeton de vérification — accès autorisé");
                    Ok(MasterKeyCheck::Unknown)
                }
                Some(v) => match self.decrypt(v) {
                    Ok(pt) if pt == KEY_VERIFY_TOKEN => {
                        log::info!("Vault v2 : clé vérifiée");
                        Ok(MasterKeyCheck::Ok)
                    }
                    _ => {
                        log::warn!("Vault v2 : clé incorrecte");
                        Ok(MasterKeyCheck::Wrong)
                    }
                },
            };
        }

        // Format v1 (age) : vérification par SHA-256 legacy (uniquement pour détection/migration).
        match &data.key_hash {
            None => {
                log::info!("Vault v1 sans hash — accès autorisé (migration requise)");
                Ok(MasterKeyCheck::Unknown)
            }
            Some(h) if *h == sha256_hex(&self.passphrase) => {
                log::info!("Vault v1 : hash SHA-256 vérifié — migration vers v2 requise");
                Ok(MasterKeyCheck::Ok)
            }
            _ => {
                log::warn!("Vault v1 : clé incorrecte");
                Ok(MasterKeyCheck::Wrong)
            }
        }
    }

    /// Migre le vault du format v1 (age) vers le format v2 (ChaCha20+Argon2id).
    ///
    /// Retourne `true` si une migration a eu lieu. À appeler après un unlock réussi.
    pub fn migrate_if_needed(&self) -> Result<bool> {
        let mut data = self.load_data()?;

        // Mode non verrouillé : déjà au format courant.
        if self.local {
            return Ok(false);
        }
        // Déjà v2 → rien à faire.
        if data.version == Some(2) || data.kdf_salt.is_some() {
            return Ok(false);
        }

        if data.entries.is_empty() {
            // Vault vide v1 → met juste à jour le format sans rien à déchiffrer.
            self.save_data(&mut data)?;
            return Ok(true);
        }

        // Copie d'origine conservée avant la première réécriture du format.
        super::safe_io::backup_once(&self.path, "v1-age");
        log::info!("Vault : migration v1 (age) → v2 (ChaCha20+Argon2id) — {} profils…",
            data.entries.len());

        let mut migrated = HashMap::new();
        for (profile_id, entry) in &data.entries {
            migrated.insert(profile_id.clone(), VaultEntry {
                address:  self.migrate_age_field(entry.address.as_deref())?,
                username: self.migrate_age_field(entry.username.as_deref())?,
                password: self.migrate_age_field(entry.password.as_deref())?,
                history:  self.migrate_age_field(entry.history.as_deref())?,
            });
        }
        data.entries  = migrated;
        data.key_hash = None;
        self.save_data(&mut data)?;
        log::info!("Vault : migration v2 terminée");
        Ok(true)
    }

    // ─── Stockage en masse (1 seule écriture disque) ──────────────────────────

    /// Chiffre et stocke plusieurs champs d'un profil en **une seule écriture disque**.
    /// Seuls les champs `Some` sont mis à jour ; les autres restent inchangés.
    pub fn store_profile(
        &self,
        profile_id: &str,
        address:  Option<&str>,
        username: Option<&str>,
        password: Option<&str>,
    ) -> Result<()> {
        let mut data = self.load_data()?;
        let entry = data.entries.entry(profile_id.to_string()).or_default();
        if let Some(a) = address  { entry.address  = Some(self.encrypt(a)?); }
        if let Some(u) = username { entry.username = Some(self.encrypt(u)?); }
        if let Some(p) = password { entry.password = Some(self.encrypt(p)?); }
        self.save_data(&mut data)
    }

    /// Déchiffre (address, username, password) en **une seule lecture disque**.
    pub fn get_profile(&self, profile_id: &str)
        -> Result<(Option<String>, Option<String>, Option<String>)>
    {
        let data = self.load_data()?;
        let e = data.entries.get(profile_id);
        Ok((
            self.decrypt_field(e.and_then(|x| x.address.as_deref()))?,
            self.decrypt_field(e.and_then(|x| x.username.as_deref()))?,
            self.decrypt_field(e.and_then(|x| x.password.as_deref()))?,
        ))
    }

    // ─── Champs individuels ───────────────────────────────────────────────────

    pub fn store_password(&self, profile_id: &str, password: &str) -> Result<()> {
        let mut data = self.load_data()?;
        data.entries.entry(profile_id.to_string()).or_default().password =
            Some(self.encrypt(password)?);
        self.save_data(&mut data)
    }

    /// true si un mot de passe est enregistré pour ce profil, sans le déchiffrer
    /// (le formulaire n'affiche que des points de remplissage).
    pub fn has_password(&self, profile_id: &str) -> bool {
        self.load_data()
            .map(|d| d.entries.get(profile_id).is_some_and(|e| e.password.is_some()))
            .unwrap_or(false)
    }

    pub fn get_password(&self, profile_id: &str) -> Result<Option<String>> {
        let data = self.load_data()?;
        self.decrypt_field(data.entries.get(profile_id).and_then(|e| e.password.as_deref()))
    }

    pub fn store_address(&self, profile_id: &str, address: &str) -> Result<()> {
        let mut data = self.load_data()?;
        data.entries.entry(profile_id.to_string()).or_default().address =
            Some(self.encrypt(address)?);
        self.save_data(&mut data)
    }

    pub fn get_address(&self, profile_id: &str) -> Result<Option<String>> {
        let data = self.load_data()?;
        self.decrypt_field(data.entries.get(profile_id).and_then(|e| e.address.as_deref()))
    }

    pub fn store_username(&self, profile_id: &str, username: &str) -> Result<()> {
        let mut data = self.load_data()?;
        data.entries.entry(profile_id.to_string()).or_default().username =
            Some(self.encrypt(username)?);
        self.save_data(&mut data)
    }

    pub fn get_username(&self, profile_id: &str) -> Result<Option<String>> {
        let data = self.load_data()?;
        self.decrypt_field(data.entries.get(profile_id).and_then(|e| e.username.as_deref()))
    }

    // ─── Suppression ──────────────────────────────────────────────────────────

    pub fn remove_password(&self, profile_id: &str) -> Result<()> {
        let mut data = self.load_data()?;
        if let Some(entry) = data.entries.get_mut(profile_id) {
            entry.password = None;
            if entry.is_empty() { data.entries.remove(profile_id); }
        }
        self.save_data(&mut data)
    }

    /// Retourne true si le profil a des entrées dans vault.toml (sans déchiffrer).
    pub fn profile_has_encrypted_data(profile_id: &str) -> bool {
        let path = AppConfig::config_dir().join("vault.toml");
        if !path.exists() { return false; }
        let Ok(text) = std::fs::read_to_string(&path) else { return false; };
        let data: VaultData = toml::from_str(&text).unwrap_or_default();
        data.entries.contains_key(profile_id)
    }

    pub fn remove_profile(&self, profile_id: &str) -> Result<()> {
        let mut data = self.load_data()?;
        data.entries.remove(profile_id);
        self.save_data(&mut data)
    }

    // ─── Historique de commandes chiffré ─────────────────────────────────────

    pub fn get_history(&self, profile_id: &str) -> Result<Vec<String>> {
        let data = self.load_data()?;
        match data.entries.get(profile_id).and_then(|e| e.history.as_deref()) {
            None => Ok(Vec::new()),
            Some(enc) => {
                let json = self.decrypt(enc)?;
                Ok(serde_json::from_str(&json).unwrap_or_default())
            }
        }
    }

    pub fn store_history(&self, profile_id: &str, commands: &[String]) -> Result<()> {
        let trimmed: Vec<&String> = commands.iter().take(20).collect();
        let json = serde_json::to_string(&trimmed)?;
        let encrypted = self.encrypt(&json)?;
        let mut data = self.load_data()?;
        data.entries.entry(profile_id.to_string()).or_default().history = Some(encrypted);
        self.save_data(&mut data)
    }

    // ─── Chiffrement interne (ChaCha20-Poly1305) ──────────────────────────────

    /// Format : base64(nonce_12_octets || ciphertext_avec_tag_poly1305).
    fn encrypt(&self, plaintext: &str) -> Result<String> {
        let cipher = ChaCha20Poly1305::new(Key::from_slice(&self.key));
        let mut nonce_bytes = [0u8; 12];
        rand::thread_rng().fill_bytes(&mut nonce_bytes);
        let nonce = Nonce::from_slice(&nonce_bytes);
        let ciphertext = cipher
            .encrypt(nonce, plaintext.as_bytes())
            .map_err(|_| anyhow::anyhow!("chiffrement ChaCha20-Poly1305 échoué"))?;
        let mut out = nonce_bytes.to_vec();
        out.extend_from_slice(&ciphertext);
        Ok(base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &out))
    }

    fn decrypt(&self, encoded: &str) -> Result<String> {
        let raw = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, encoded)
            .context("décodage base64")?;
        if raw.len() < 12 {
            bail!("données chiffrées trop courtes (< 12 octets)");
        }
        let (nonce_bytes, ciphertext) = raw.split_at(12);
        let cipher = ChaCha20Poly1305::new(Key::from_slice(&self.key));
        let nonce = Nonce::from_slice(nonce_bytes);
        let plaintext = cipher
            .decrypt(nonce, ciphertext)
            .map_err(|_| anyhow::anyhow!("déchiffrement échoué — clé incorrecte ou données corrompues"))?;
        Ok(String::from_utf8(plaintext).context("décodage UTF-8")?)
    }

    fn decrypt_field(&self, enc: Option<&str>) -> Result<Option<String>> {
        match enc {
            None      => Ok(None),
            Some(enc) => Ok(Some(self.decrypt(enc)?)),
        }
    }

    // ─── Migration v1 (age) → v2 ─────────────────────────────────────────────

    fn migrate_age_field(&self, enc: Option<&str>) -> Result<Option<String>> {
        match enc {
            None      => Ok(None),
            Some(enc) => Ok(Some(self.encrypt(&age_decrypt(enc, &self.passphrase)?)?)),
        }
    }

    // ─── Persistance ─────────────────────────────────────────────────────────

    fn load_data(&self) -> Result<VaultData> {
        if !self.path.exists() {
            return Ok(VaultData::default());
        }
        let text = std::fs::read_to_string(&self.path)?;
        match toml::from_str(&text) {
            Ok(d) => Ok(d),
            Err(e) => {
                // Ne jamais repartir d'un coffre vide : la prochaine écriture effacerait
                // tous les secrets. On garde une copie `.bak-<date>` et on signale l'erreur.
                let bak = super::safe_io::backup_unreadable(&self.path);
                bail!("vault.toml illisible ({e}) ; copie conservée : {bak:?}")
            }
        }
    }

    fn save_data(&self, data: &mut VaultData) -> Result<()> {
        data.version  = Some(2);
        data.mode     = if self.local { Some(MODE_LOCAL.to_string()) } else { None };
        data.kdf_salt = Some(base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            &self.salt,
        ));
        // Génère le jeton de vérification une seule fois.
        if data.key_verify.is_none() {
            data.key_verify = Some(self.encrypt(KEY_VERIFY_TOKEN)?);
        }
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        super::safe_io::write_atomic(&self.path, &toml::to_string_pretty(data)?)?;
        Ok(())
    }
}

// ─── Helpers internes ─────────────────────────────────────────────────────────

fn load_salt_from_file(path: &std::path::Path) -> Option<[u8; 16]> {
    let text = std::fs::read_to_string(path).ok()?;
    let data: VaultData = toml::from_str(&text).ok()?;
    let encoded = data.kdf_salt?;
    let bytes = base64::Engine::decode(
        &base64::engine::general_purpose::STANDARD, &encoded,
    ).ok()?;
    if bytes.len() == 16 {
        let mut arr = [0u8; 16];
        arr.copy_from_slice(&bytes);
        Some(arr)
    } else {
        None
    }
}

/// Argon2id avec m=32 MiB, t=2, p=1 ≈ 50-100 ms sur hardware moderne.
/// S'exécute une seule fois par session (au déverrouillage).
fn derive_key(passphrase: &str, salt: &[u8; 16]) -> [u8; 32] {
    let params = Params::new(32768, 2, 1, Some(32))
        .expect("paramètres Argon2 invalides");
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut key = [0u8; 32];
    argon2
        .hash_password_into(passphrase.as_bytes(), salt, &mut key)
        .expect("dérivation Argon2id échouée");
    key
}

/// SHA-256 hex (utilisé uniquement pour la compatibilité v1 legacy).
fn sha256_hex(s: &str) -> String {
    let mut h = Sha256::new();
    h.update(s.as_bytes());
    format!("{:x}", h.finalize())
}

/// Déchiffre un champ au format age v1 (utilisé uniquement pendant la migration).
fn age_decrypt(encoded: &str, passphrase: &str) -> Result<String> {
    use age::secrecy::SecretString;
    let pass = SecretString::from(passphrase.to_string());
    let raw = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, encoded)
        .context("base64 (migration age)")?;
    let decryptor = age::Decryptor::new_buffered(raw.as_slice())
        .context("déchiffreur age (migration)")?;
    let mut reader = match decryptor {
        age::Decryptor::Passphrase(d) => d
            .decrypt(&pass, Some(20))
            .context("déchiffrement age (migration)")?,
        _ => bail!("type de déchiffreur age inattendu"),
    };
    let mut plaintext = String::new();
    reader.read_to_string(&mut plaintext)?;
    Ok(plaintext)
}

// ─── Tests ────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_vault(key: &str) -> (Vault, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let mut salt = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut salt);
        let derived = derive_key(key, &salt);
        let v = Vault {
            path:       dir.path().join("vault.toml"),
            salt,
            key:        derived,
            passphrase: key.to_string(),
            local: false,
        };
        (v, dir)
    }

    #[test]
    fn round_trip_password() {
        let (vault, _dir) = temp_vault("clé-test-123");
        vault.store_password("p1", "s3cr3t!").unwrap();
        assert_eq!(vault.get_password("p1").unwrap(), Some("s3cr3t!".into()));
    }

    #[test]
    fn round_trip_profile_bulk() {
        let (vault, _dir) = temp_vault("clé-test");
        vault.store_profile("p1", Some("192.168.1.10"), Some("alice"), Some("pwd")).unwrap();
        let (addr, user, pw) = vault.get_profile("p1").unwrap();
        assert_eq!(addr, Some("192.168.1.10".into()));
        assert_eq!(user, Some("alice".into()));
        assert_eq!(pw,   Some("pwd".into()));
    }

    #[test]
    fn wrong_key_detected() {
        let (vault_a, dir) = temp_vault("bonne-cle");
        vault_a.store_password("p1", "secret").unwrap();

        let bad_key = derive_key("mauvaise-cle", &vault_a.salt);
        let vault_b = Vault {
            path:       dir.path().join("vault.toml"),
            salt:       vault_a.salt,
            key:        bad_key,
            passphrase: "mauvaise-cle".into(),
            local:      false,
        };
        assert!(matches!(vault_b.master_key_ok().unwrap(), MasterKeyCheck::Wrong));
    }

    #[test]
    fn remove_profile_purge() {
        let (vault, _dir) = temp_vault("cle");
        vault.store_profile("p1", Some("10.0.0.1"), Some("root"), Some("pw")).unwrap();
        vault.remove_profile("p1").unwrap();
        let (a, u, p) = vault.get_profile("p1").unwrap();
        assert!(a.is_none() && u.is_none() && p.is_none());
    }

    #[test]
    fn profil_absent_retourne_none() {
        let (vault, _dir) = temp_vault("cle");
        assert!(vault.get_password("inexistant").unwrap().is_none());
        let (a, u, p) = vault.get_profile("inexistant").unwrap();
        assert!(a.is_none() && u.is_none() && p.is_none());
    }

    #[test]
    fn round_trip_history() {
        let (vault, _dir) = temp_vault("cle");
        let cmds: Vec<String> = vec!["ls -la".into(), "cd /tmp".into()];
        vault.store_history("p1", &cmds).unwrap();
        let got = vault.get_history("p1").unwrap();
        assert_eq!(got, cmds);
    }

    // ─── Compatibilité avec les coffres écrits par les versions précédentes ──────

    /// Reproduit à la main le format écrit par v0.4.x à v0.7.0 (paramètres Argon2id,
    /// jeton de vérification et mise en forme figés en dur, indépendants du code actuel).
    fn old_format_vault(dir: &std::path::Path, master: &str, secret: &str) -> std::path::PathBuf {
        use base64::Engine as _;
        let b64 = &base64::engine::general_purpose::STANDARD;
        let salt = [7u8; 16];
        let mut key = [0u8; 32];
        Argon2::new(Algorithm::Argon2id, Version::V0x13, Params::new(32768, 2, 1, Some(32)).unwrap())
            .hash_password_into(master.as_bytes(), &salt, &mut key)
            .unwrap();
        let enc = |pt: &str| {
            let nonce = [3u8; 12];
            let ct = ChaCha20Poly1305::new(Key::from_slice(&key))
                .encrypt(Nonce::from_slice(&nonce), pt.as_bytes())
                .unwrap();
            let mut raw = nonce.to_vec();
            raw.extend(ct);
            b64.encode(raw)
        };
        let toml = format!(
            "version = 2\nkdf_salt = \"{}\"\nkey_verify = \"{}\"\n\n[entries.p1]\naddress = \"{}\"\nusername = \"{}\"\npassword = \"{}\"\nhistory = \"{}\"\n",
            b64.encode(salt),
            enc("betterssh-vault-v2"),
            enc("host.example"),
            enc("alice"),
            enc(secret),
            enc("[\"ls\",\"pwd\"]"),
        );
        let path = dir.join("vault.toml");
        std::fs::write(&path, toml).unwrap();
        path
    }

    #[test]
    fn un_coffre_des_versions_precedentes_se_relit_et_se_resauvegarde_sans_perte() {
        let dir = tempfile::tempdir().unwrap();
        let path = old_format_vault(dir.path(), "cle-maitre", "s3cret");
        let v = Vault::at(path.clone(), "cle-maitre");
        assert!(matches!(v.master_key_ok().unwrap(), MasterKeyCheck::Ok));
        assert_eq!(Vault::mode_at(&path), VaultMode::Locked);
        let (a, u, p) = v.get_profile("p1").unwrap();
        assert_eq!((a.as_deref(), u.as_deref(), p.as_deref()), (Some("host.example"), Some("alice"), Some("s3cret")));
        assert_eq!(v.get_history("p1").unwrap(), vec!["ls", "pwd"]);
        // Ouvrir ne réécrit rien ; migrate_if_needed (déjà v2) non plus.
        let before = std::fs::read(&path).unwrap();
        assert!(!v.migrate_if_needed().unwrap());
        assert_eq!(std::fs::read(&path).unwrap(), before);
        // Une écriture ajoute sans retirer : l'entrée existante reste intacte.
        v.store_profile("p2", Some("autre"), None, Some("x")).unwrap();
        assert_eq!(v.get_password("p1").unwrap().as_deref(), Some("s3cret"));
        assert_eq!(v.get_history("p1").unwrap(), vec!["ls", "pwd"]);
        // Mauvaise clé : refusée.
        let bad = Vault::at(path, "mauvaise");
        assert!(matches!(bad.master_key_ok().unwrap(), MasterKeyCheck::Wrong));
    }

    #[test]
    fn un_coffre_illisible_n_est_jamais_ecrase() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vault.toml");
        std::fs::write(&path, "version = [pas du toml").unwrap();
        let v = Vault::at(path.clone(), "k");
        assert!(v.store_password("p", "x").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "version = [pas du toml");
        let baks = std::fs::read_dir(dir.path()).unwrap()
            .filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().contains(".bak-"))
            .count();
        assert_eq!(baks, 1);
        assert_eq!(Vault::mode_at(&path), VaultMode::Locked);
    }

    // ─── Profil non verrouillé (sans mot de passe maître) ────────────────────────

    #[test]
    fn profil_non_verrouille_enregistre_et_relit_le_mot_de_passe() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vault.toml");
        assert_eq!(Vault::mode_at(&path), VaultMode::Fresh);
        let v = Vault::open_local_at(path.clone()).unwrap();
        v.store_profile("p1", Some("srv"), Some("bobby"), Some("motdepasse-unique-42")).unwrap();
        assert_eq!(Vault::mode_at(&path), VaultMode::Local);
        // Réouverture (nouveau démarrage) : même secret, sans aucune saisie.
        let again = Vault::open_local_at(path.clone()).unwrap();
        assert!(again.has_password("p1"));
        assert_eq!(again.get_password("p1").unwrap().as_deref(), Some("motdepasse-unique-42"));
        // Jamais de secret en clair dans les fichiers du dossier.
        for e in std::fs::read_dir(dir.path()).unwrap() {
            let bytes = std::fs::read(e.unwrap().path()).unwrap();
            assert!(!bytes.windows(20).any(|w| w == b"motdepasse-unique-42"));
            assert!(!bytes.windows(5).any(|w| w == b"bobby"));
        }
        // Un coffre verrouillé n'est pas ouvrable en mode local.
        let locked = dir.path().join("sub");
        std::fs::create_dir_all(&locked).unwrap();
        let lp = old_format_vault(&locked, "m", "s");
        assert!(Vault::open_local_at(lp).is_err());
    }

    #[test]
    fn non_verrouille_vers_verrouille_vers_non_verrouille_sans_perte() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vault.toml");
        let local = Vault::open_local_at(path.clone()).unwrap();
        local.store_profile("p1", Some("srv1"), Some("u1"), Some("pw1")).unwrap();
        local.store_profile("p2", Some("srv2"), Some("u2"), Some("pw2")).unwrap();
        local.store_history("p1", &["ls".to_string(), "pwd".to_string()]).unwrap();

        let locked = local.lock_with_master("maitre").unwrap();
        assert!(!locked.is_local());
        assert_eq!(Vault::mode_at(&path), VaultMode::Locked);
        let reopened = Vault::at(path.clone(), "maitre");
        assert!(matches!(reopened.master_key_ok().unwrap(), MasterKeyCheck::Ok));
        assert_eq!(reopened.get_profile("p2").unwrap().2.as_deref(), Some("pw2"));
        assert_eq!(reopened.get_history("p1").unwrap(), vec!["ls", "pwd"]);
        assert!(matches!(Vault::at(path.clone(), "autre").master_key_ok().unwrap(), MasterKeyCheck::Wrong));

        let back = reopened.unlock_to_local().unwrap();
        assert!(back.is_local());
        let final_v = Vault::open_local_at(path.clone()).unwrap();
        assert_eq!(final_v.get_profile("p1").unwrap(), (Some("srv1".into()), Some("u1".into()), Some("pw1".into())));
        assert_eq!(final_v.get_password("p2").unwrap().as_deref(), Some("pw2"));
        assert_eq!(final_v.get_history("p1").unwrap(), vec!["ls", "pwd"]);
        // Copies d'avant chaque bascule conservées.
        assert!(dir.path().join("vault.toml.bak-avant-mdp-maitre").is_file());
        assert!(dir.path().join("vault.toml.bak-avant-profil-non-verrouille").is_file());
    }

    #[test]
    fn effacer_puis_champ_intact_ne_touche_pas_au_coffre() {
        use crate::config::secret::{secret_update, SecretUpdate};
        let dir = tempfile::tempdir().unwrap();
        let v = Vault::open_local_at(dir.path().join("vault.toml")).unwrap();
        v.store_password("p", "garde").unwrap();
        let before = std::fs::read(dir.path().join("vault.toml")).unwrap();
        // Champ laissé intact : aucune écriture (octets identiques).
        assert_eq!(secret_update("", false), SecretUpdate::Keep);
        assert_eq!(std::fs::read(dir.path().join("vault.toml")).unwrap(), before);
        assert_eq!(v.get_password("p").unwrap().as_deref(), Some("garde"));
        // Effacer supprime seulement le secret.
        v.remove_password("p").unwrap();
        assert!(!v.has_password("p"));
    }
}
