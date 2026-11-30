/// Profils de connexion SSH et configuration globale de l'application.
/// Sauvegarde dans ~/.rustshell/config.toml et ~/.rustshell/profiles.toml
use anyhow::Result;
use chrono::{DateTime, Utc};
use dirs::home_dir;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

// ─── Méthode d'authentification ───────────────────────────────────────────────

/// Méthode utilisée pour s'authentifier auprès du serveur SSH.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum AuthMethod {
    /// Mot de passe chiffré dans le vault local (age).
    Password,
    /// Clé privée ed25519 ou RSA lue depuis le disque.
    PublicKey { identity_file: String },
    /// Délégation à l'agent SSH système (SSH_AUTH_SOCK / Pageant).
    Agent,
}

impl AuthMethod {
    /// true si la méthode utilise un secret du coffre : mot de passe, ou phrase
    /// secrète de la clé privée (le secret est le même champ dans le formulaire).
    pub fn uses_secret(&self) -> bool {
        matches!(self, Self::Password | Self::PublicKey { .. })
    }
}

impl Default for AuthMethod {
    fn default() -> Self {
        Self::Password
    }
}

/// Valeurs par défaut des champs absents d'un profil écrit par une version plus ancienne.
fn default_port() -> u16 { 22 }
fn default_timeout_secs() -> u64 { 30 }

// ─── Profil de connexion ──────────────────────────────────────────────────────

/// Représente une connexion SSH sauvegardée.
/// Tous les champs sont persistés dans profiles.toml (sauf le mot de passe
/// qui va dans vault.toml chiffré avec age).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectionProfile {
    /// Identifiant unique généré à la création du profil.
    pub id: String,
    /// Nom affiché dans la barre latérale (ex: "Serveur Web Prod").
    #[serde(default)]
    pub name: String,
    /// Adresse IP ou nom d'hôte DNS.
    /// Stocké uniquement dans le vault chiffré — jamais en clair sur le disque.
    #[serde(skip)]
    pub host: String,
    /// Port SSH (22 par défaut).
    #[serde(default = "default_port")]
    pub port: u16,
    /// Nom d'utilisateur pour la connexion.
    /// Stocké uniquement dans le vault chiffré — jamais en clair sur le disque.
    #[serde(skip)]
    pub username: String,
    /// Méthode d'authentification choisie.
    #[serde(default)]
    pub auth_method: AuthMethod,
    /// Étiquettes pour grouper / filtrer les profils.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Couleur d'accentuation RGB affichée dans la barre latérale.
    #[serde(default)]
    pub color_tag: Option<[u8; 3]>,
    /// Horodatage de la dernière connexion réussie.
    #[serde(default)]
    pub last_connected: Option<DateTime<Utc>>,
    /// Hôte intermédiaire (bastion / ProxyJump).
    #[serde(default)]
    pub jump_host: Option<String>,
    /// Délai max avant d'abandonner la connexion.
    #[serde(default = "default_timeout_secs")]
    pub connection_timeout_secs: u64,
}

impl Default for ConnectionProfile {
    fn default() -> Self {
        Self {
            id: uuid(),
            name: String::new(),
            host: String::new(),
            port: 22,
            username: String::new(),
            auth_method: AuthMethod::default(),
            tags: Vec::new(),
            color_tag: None,
            last_connected: None,
            jump_host: None,
            connection_timeout_secs: 30,
        }
    }
}

impl ConnectionProfile {
    /// Crée un profil minimal avec nom, hôte et utilisateur.
    pub fn new(name: impl Into<String>, host: impl Into<String>, username: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            host: host.into(),
            username: username.into(),
            ..Default::default()
        }
    }

    /// Nettoie hôte, port et utilisateur (espaces, `user@hôte`, `hôte:port`, IPv6 entre
    /// crochets) avant sauvegarde et connexion : voir `ssh::target`.
    pub fn normalize_target(&mut self) {
        use crate::ssh::target::{clean, normalize};
        match normalize(&self.host, self.port, &self.username, None) {
            Ok(t) => {
                self.host = t.host;
                self.port = t.port;
                self.username = t.user;
            }
            // Champ vide : on nettoie quand même ce qui est saisi ; l'erreur précise
            // (hôte ou utilisateur manquant) est signalée à la connexion.
            Err(_) => {
                self.host = clean(&self.host);
                self.username = clean(&self.username);
            }
        }
    }

    /// Retourne le nom à afficher : le nom personnalisé si défini, sinon l'hôte.
    pub fn display_name(&self) -> &str {
        if self.name.is_empty() { &self.host } else { &self.name }
    }
}

// ─── Configuration globale ────────────────────────────────────────────────────

/// Configuration complète de l'application, sérialisée en TOML.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    /// Liste des profils de connexion (écrit dans profiles.toml séparé).
    pub profiles: Vec<ConnectionProfile>,
    /// Paramètres visuels (thème, couleurs).
    pub theme: ThemeConfig,
    /// Paramètres du terminal (police, défilement).
    pub terminal: TerminalConfig,
    /// Paramètres par défaut du scan réseau.
    pub network: NetworkDefaults,
    /// Derniers réglages de liaison série (proposés à l'ouverture suivante).
    pub serial: crate::network::serial::SerialSettings,
}

/// Paramètres d'apparence de l'interface.
#[derive(Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeConfig {
    /// true = thème sombre, false = thème clair.
    pub dark_mode: bool,
    /// Palette de couleurs du terminal ("Dracula", "Solarized", "One Dark", "Custom").
    pub terminal_theme: String,
}

impl Default for ThemeConfig {
    fn default() -> Self {
        Self { dark_mode: true, terminal_theme: "Dracula".into() }
    }
}

/// Paramètres de la police et du défilement du terminal.
#[derive(Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct TerminalConfig {
    /// Taille de la police en points (8.0 – 32.0).
    pub font_size: f32,
    /// Nombre maximum de lignes gardées en mémoire pour le défilement.
    pub scrollback_lines: usize,
    /// Préréglage nommé affiché dans les préférences ("Petite", "Normale", etc.).
    pub font_preset: String,
}

impl Default for TerminalConfig {
    fn default() -> Self {
        Self {
            font_size: 13.0,
            scrollback_lines: 10_000,
            font_preset: "normal".into(),
        }
    }
}

/// Paramètres réseau par défaut pour le scanner.
#[derive(Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct NetworkDefaults {
    /// Plage CIDR ou étendue à scanner (ex: "192.168.1.0/24").
    pub target_cidr: String,
    /// Port SSH à tester sur chaque hôte.
    pub ssh_port: u16,
    /// Délai de connexion TCP par hôte en millisecondes.
    pub timeout_ms: u64,
    /// Nombre de connexions simultanées lors du scan.
    pub concurrency: usize,
}

impl Default for NetworkDefaults {
    fn default() -> Self {
        Self {
            // Valeur générique ; remplacée par auto-détection au démarrage.
            target_cidr: "192.168.1.0/24".into(),
            ssh_port: 22,
            timeout_ms: 500,
            concurrency: 64,
        }
    }
}

// ─── Chemins et persistance ───────────────────────────────────────────────────

impl AppConfig {
    /// Répertoire de configuration de l'application (`~/.betterssh/`).
    /// Dossier de données, déterminé une fois au démarrage.
    ///
    /// Les programmes de la suite sont portables : par défaut `rusty_bssh-data` à côté
    /// de l'exécutable (`rusty_core::paths`, repli sur le dossier de configuration de
    /// l'utilisateur). L'ancien dossier `~/.betterssh` reste utilisé s'il contient déjà
    /// des profils, une configuration ou un coffre, pour ne rien perdre à la mise à jour,
    /// sauf si un dossier `rusty_bssh-data` existe déjà à côté de l'exécutable : ce
    /// dossier portable explicite l'emporte toujours.
    pub fn config_dir() -> PathBuf {
        static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
        DIR.get_or_init(|| {
            let portable = std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(|d| d.join(format!("{}-data", crate::app::APP_ID))));
            if let Some(dir) = portable.filter(|d| d.is_dir()) {
                return dir;
            }
            let legacy = home_dir().map(|h| h.join(".betterssh"));
            match legacy {
                Some(dir)
                    if ["config.toml", "profiles.toml", "vault.toml"]
                        .iter()
                        .any(|f| dir.join(f).is_file()) =>
                {
                    dir
                }
                _ => rusty_core::paths::data_dir(crate::app::APP_ID),
            }
        })
        .clone()
    }

    /// Ancien dossier des langues (`%APPDATA%/rusty-suite/betterssh`), lu une seule
    /// fois pour reprendre le choix de langue des versions précédentes.
    pub fn legacy_lang_dirs() -> Vec<PathBuf> {
        let mut dirs = Vec::new();
        if let Ok(appdata) = std::env::var("APPDATA") {
            dirs.push(PathBuf::from(appdata).join("rusty-suite").join("betterssh"));
        }
        if let Some(home) = home_dir() {
            dirs.push(home.join(".betterssh"));
            dirs.push(home.join("betterssh"));
        }
        dirs
    }

    pub fn config_path() -> PathBuf {
        Self::config_dir().join("config.toml")
    }

    pub fn profiles_path() -> PathBuf {
        Self::config_dir().join("profiles.toml")
    }

    /// Charge la configuration depuis le dossier de données (voir `load_from`).
    pub fn load() -> Self {
        Self::load_from(&Self::config_dir()).config
    }

    /// Charge la configuration et les profils depuis `dir`, sans jamais perdre de données :
    /// un fichier illisible est copié en `<nom>.bak-<date>` (et signalé dans le rapport),
    /// et les profils lisibles sont conservés un par un. `config.toml` et `profiles.toml`
    /// sont lus indépendamment : l'échec de l'un ne fait pas perdre l'autre.
    pub fn load_from(dir: &Path) -> LoadReport {
        let mut report = LoadReport::default();
        let cpath = dir.join("config.toml");
        if cpath.exists() {
            match std::fs::read_to_string(&cpath)
                .map_err(|e| e.to_string())
                .and_then(|t| toml::from_str::<Self>(&t).map_err(|e| e.to_string()))
            {
                Ok(c) => report.config = c,
                Err(e) => {
                    log::error!("config.toml illisible : {e}");
                    report.note_unreadable(&cpath);
                }
            }
        }

        // Les profils sont dans un fichier séparé pour éviter les conflits de merge.
        let ppath = dir.join("profiles.toml");
        if ppath.exists() {
            match std::fs::read_to_string(&ppath) {
                Ok(text) => {
                    let (profiles, skipped) = parse_profiles(&text);
                    if skipped {
                        report.note_unreadable(&ppath);
                    }
                    // Un fichier de profils illisible en entier ne doit pas vider une
                    // liste déjà lue dans config.toml.
                    if !profiles.is_empty() || report.config.profiles.is_empty() {
                        report.config.profiles = profiles;
                    }
                }
                Err(_) => report.note_unreadable(&ppath),
            }
        }
        report
    }

    /// Persiste la configuration et les profils sur le disque.
    pub fn save(&self) -> Result<()> {
        self.save_to(&Self::config_dir())
    }

    /// Persiste dans `dir` (écriture atomique de chaque fichier).
    pub fn save_to(&self, dir: &Path) -> Result<()> {
        std::fs::create_dir_all(dir)?;

        // Config principale (le format historique y inclut aussi les profils).
        let text = toml::to_string_pretty(self)?;
        super::safe_io::write_atomic(&dir.join("config.toml"), &text)?;

        // Profils dans leur propre fichier.
        #[derive(Serialize)]
        struct ProfileList<'a> { profiles: &'a Vec<ConnectionProfile> }
        let ptxt = toml::to_string_pretty(&ProfileList { profiles: &self.profiles })?;
        super::safe_io::write_atomic(&dir.join("profiles.toml"), &ptxt)?;

        Ok(())
    }
}

/// Résultat d'un chargement : configuration + fichiers illisibles mis de côté.
#[derive(Debug, Default)]
pub struct LoadReport {
    pub config: AppConfig,
    /// Sauvegardes `.bak-<date>` créées pour des fichiers (en partie) illisibles.
    pub backups: Vec<PathBuf>,
}

impl LoadReport {
    fn note_unreadable(&mut self, path: &Path) {
        if let Some(b) = super::safe_io::backup_unreadable(path) {
            self.backups.push(b);
        }
    }
}

/// Lit les profils un par un : un profil invalide est ignoré (le fichier d'origine est
/// sauvegardé par l'appelant) sans faire perdre les autres. Renvoie (profils, ignorés ?).
fn parse_profiles(text: &str) -> (Vec<ConnectionProfile>, bool) {
    let Ok(table) = text.parse::<toml::Table>() else { return (Vec::new(), true) };
    let Some(items) = table.get("profiles").and_then(|v| v.as_array()) else {
        // Aucune clé `profiles` : fichier vide ou d'un autre format.
        return (Vec::new(), !table.is_empty());
    };
    let mut skipped = false;
    let profiles = items
        .iter()
        .filter_map(|v| match v.clone().try_into::<ConnectionProfile>() {
            Ok(p) => Some(p),
            Err(e) => {
                log::error!("profil illisible ignoré : {e}");
                skipped = true;
                None
            }
        })
        .collect();
    (profiles, skipped)
}

// ─── Utilitaires ──────────────────────────────────────────────────────────────

/// Génère un UUID v4 simplifié (16 octets aléatoires en hex).
fn uuid() -> String {
    use rand::Rng;
    let mut rng = rand::thread_rng();
    format!(
        "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
        rng.gen::<u32>(),
        rng.gen::<u16>(),
        rng.gen::<u16>(),
        rng.gen::<u16>(),
        rng.gen::<u64>() & 0xffffffffffff_u64,
    )
}

// ─── Compatibilité des fichiers écrits par les versions précédentes ───────────

#[cfg(test)]
mod tests {
    use super::*;

    /// Structures de v0.4.x à v0.6.0 reproduites telles quelles (sans `#[serde(default)]`) :
    /// elles servent à produire des fichiers identiques à ceux que ces versions écrivaient.
    mod ancien {
        use super::*;

        #[derive(Serialize)]
        pub enum Auth {
            Password,
            PublicKey { identity_file: String },
            Agent,
        }

        #[derive(Serialize)]
        pub struct Profil {
            pub id: String,
            pub name: String,
            pub port: u16,
            pub auth_method: Auth,
            pub tags: Vec<String>,
            pub color_tag: Option<[u8; 3]>,
            pub last_connected: Option<DateTime<Utc>>,
            pub jump_host: Option<String>,
            pub connection_timeout_secs: u64,
        }

        #[derive(Serialize)]
        pub struct Liste {
            pub profiles: Vec<Profil>,
        }

        #[derive(Serialize)]
        pub struct Theme { pub dark_mode: bool, pub terminal_theme: String }
        #[derive(Serialize)]
        pub struct Terminal { pub font_size: f32, pub scrollback_lines: usize, pub font_preset: String }
        #[derive(Serialize)]
        pub struct Reseau { pub target_cidr: String, pub ssh_port: u16, pub timeout_ms: u64, pub concurrency: usize }
        #[derive(Serialize)]
        pub struct Config {
            pub profiles: Vec<Profil>,
            pub theme: Theme,
            pub terminal: Terminal,
            pub network: Reseau,
        }

        pub fn profils() -> Vec<Profil> {
            vec![
                Profil {
                    id: "id-1".into(), name: "Serveur A".into(), port: 2222,
                    auth_method: Auth::Password, tags: vec!["prod".into(), "web".into()],
                    color_tag: Some([10, 20, 30]), last_connected: Some("2024-05-01T10:00:00Z".parse().unwrap()),
                    jump_host: Some("bastion.example".into()), connection_timeout_secs: 45,
                },
                Profil {
                    id: "id-2".into(), name: "Serveur B".into(), port: 22,
                    auth_method: Auth::PublicKey { identity_file: "/cles/id_ed25519".into() },
                    tags: vec![], color_tag: None, last_connected: None, jump_host: None,
                    connection_timeout_secs: 30,
                },
                Profil {
                    id: "id-3".into(), name: String::new(), port: 22, auth_method: Auth::Agent,
                    tags: vec![], color_tag: None, last_connected: None, jump_host: None,
                    connection_timeout_secs: 30,
                },
            ]
        }

        pub fn config() -> Config {
            Config {
                profiles: profils(),
                theme: Theme { dark_mode: false, terminal_theme: "One Dark".into() },
                terminal: Terminal { font_size: 16.0, scrollback_lines: 5000, font_preset: "large".into() },
                network: Reseau { target_cidr: "10.0.0.0/24".into(), ssh_port: 2200, timeout_ms: 800, concurrency: 32 },
            }
        }
    }

    fn ecrit_ancien_format(dir: &Path) {
        std::fs::write(dir.join("config.toml"), toml::to_string_pretty(&ancien::config()).unwrap()).unwrap();
        std::fs::write(
            dir.join("profiles.toml"),
            toml::to_string_pretty(&ancien::Liste { profiles: ancien::profils() }).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn les_fichiers_des_versions_precedentes_se_chargent_sans_perte() {
        let d = tempfile::tempdir().unwrap();
        ecrit_ancien_format(d.path());
        let r = AppConfig::load_from(d.path());
        assert!(r.backups.is_empty());
        let c = r.config;
        assert_eq!(c.profiles.len(), 3);
        assert_eq!(c.profiles[0].name, "Serveur A");
        assert_eq!(c.profiles[0].port, 2222);
        assert_eq!(c.profiles[0].auth_method, AuthMethod::Password);
        assert_eq!(c.profiles[0].tags, vec!["prod", "web"]);
        assert_eq!(c.profiles[0].color_tag, Some([10, 20, 30]));
        assert_eq!(c.profiles[0].jump_host.as_deref(), Some("bastion.example"));
        assert_eq!(c.profiles[0].connection_timeout_secs, 45);
        assert!(c.profiles[0].last_connected.is_some());
        assert_eq!(c.profiles[1].auth_method, AuthMethod::PublicKey { identity_file: "/cles/id_ed25519".into() });
        assert_eq!(c.profiles[2].auth_method, AuthMethod::Agent);
        assert!(!c.theme.dark_mode);
        assert_eq!(c.theme.terminal_theme, "One Dark");
        assert_eq!(c.terminal.font_size, 16.0);
        assert_eq!(c.terminal.scrollback_lines, 5000);
        assert_eq!(c.network.ssh_port, 2200);
        assert_eq!(c.network.target_cidr, "10.0.0.0/24");
    }

    #[test]
    fn charger_puis_sauvegarder_sans_changement_donne_des_donnees_equivalentes() {
        let d = tempfile::tempdir().unwrap();
        ecrit_ancien_format(d.path());
        let avant_profils = std::fs::read_to_string(d.path().join("profiles.toml")).unwrap();
        let c = AppConfig::load_from(d.path()).config;
        c.save_to(d.path()).unwrap();
        let apres: toml::Table = std::fs::read_to_string(d.path().join("profiles.toml")).unwrap().parse().unwrap();
        let avant: toml::Table = avant_profils.parse().unwrap();
        assert_eq!(avant, apres);
        let recharge = AppConfig::load_from(d.path()).config;
        assert_eq!(recharge.profiles.len(), 3);
        assert_eq!(recharge.terminal.font_size, 16.0);
    }

    #[test]
    fn des_champs_manquants_ou_inconnus_ne_cassent_pas_le_chargement() {
        let d = tempfile::tempdir().unwrap();
        // Profil minimal (champs ajoutés plus tard absents) + champ inconnu d'une version future.
        std::fs::write(
            d.path().join("profiles.toml"),
            "[[profiles]]\nid = \"x\"\nchamp_futur = 1\n[[profiles]]\nid = \"y\"\nname = \"Y\"\nport = 2200\n",
        )
        .unwrap();
        std::fs::write(d.path().join("config.toml"), "[terminal]\nfont_size = 18.0\nautre = true\n").unwrap();
        let r = AppConfig::load_from(d.path());
        assert!(r.backups.is_empty());
        assert_eq!(r.config.profiles.len(), 2);
        assert_eq!(r.config.profiles[0].port, 22);
        assert_eq!(r.config.profiles[0].connection_timeout_secs, 30);
        assert_eq!(r.config.profiles[1].port, 2200);
        assert_eq!(r.config.terminal.font_size, 18.0);
        assert_eq!(r.config.terminal.scrollback_lines, 10_000);
    }

    #[test]
    fn un_profil_invalide_est_sauvegarde_et_les_autres_sont_gardes() {
        let d = tempfile::tempdir().unwrap();
        let contenu = "[[profiles]]\nid = \"ok\"\nname = \"OK\"\n[[profiles]]\nid = \"mauvais\"\nport = \"pas un nombre\"\n";
        std::fs::write(d.path().join("profiles.toml"), contenu).unwrap();
        let r = AppConfig::load_from(d.path());
        assert_eq!(r.config.profiles.len(), 1);
        assert_eq!(r.backups.len(), 1);
        assert_eq!(std::fs::read_to_string(&r.backups[0]).unwrap(), contenu);
    }

    #[test]
    fn un_fichier_illisible_est_copie_et_ne_vide_pas_l_autre() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("config.toml"), "ceci [n'est pas valide").unwrap();
        std::fs::write(
            d.path().join("profiles.toml"),
            toml::to_string_pretty(&ancien::Liste { profiles: ancien::profils() }).unwrap(),
        )
        .unwrap();
        let r = AppConfig::load_from(d.path());
        assert_eq!(r.config.profiles.len(), 3);
        assert_eq!(r.backups.len(), 1);
        assert_eq!(std::fs::read_to_string(&r.backups[0]).unwrap(), "ceci [n'est pas valide");
    }

    #[test]
    fn la_normalisation_ne_change_rien_tant_que_l_utilisateur_n_enregistre_pas() {
        // Charger ne normalise pas : hôte/utilisateur (hors fichier) restent vides, le port
        // et les autres champs sont ceux du fichier.
        let d = tempfile::tempdir().unwrap();
        ecrit_ancien_format(d.path());
        let c = AppConfig::load_from(d.path()).config;
        assert!(c.profiles.iter().all(|p| p.host.is_empty() && p.username.is_empty()));
        assert_eq!(c.profiles[0].port, 2222);
        // À l'enregistrement : seuls espaces et formes `user@hôte:port` sont nettoyés.
        let mut p = c.profiles[0].clone();
        p.host = "  Srv.Example  ".into();
        p.username = " bob ".into();
        p.normalize_target();
        assert_eq!((p.host.as_str(), p.username.as_str(), p.port), ("Srv.Example", "bob", 2222));
        assert_eq!(p.name, "Serveur A");
        assert_eq!(p.tags, vec!["prod", "web"]);
        assert_eq!(p.jump_host.as_deref(), Some("bastion.example"));
        assert_eq!(p.auth_method, AuthMethod::Password);
    }

    #[test]
    fn aucun_secret_ni_hote_en_clair_dans_le_fichier_des_profils() {
        let d = tempfile::tempdir().unwrap();
        let mut cfg = AppConfig::default();
        let mut p = ConnectionProfile::new("Mon serveur", "hote-secret.example", "utilisateur-secret");
        p.id = "id-z".into();
        cfg.profiles.push(p);
        cfg.save_to(d.path()).unwrap();
        for f in ["config.toml", "profiles.toml"] {
            let t = std::fs::read_to_string(d.path().join(f)).unwrap();
            assert!(!t.contains("hote-secret") && !t.contains("utilisateur-secret"));
        }
    }
}
