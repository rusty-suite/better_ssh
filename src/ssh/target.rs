/// Normalisation de la cible de connexion (hôte, port, utilisateur) saisie dans les
/// formulaires. Point unique : tous les chemins (profil, scan réseau, reconnexion)
/// passent ici avant d'ouvrir la moindre socket.
///
/// Pourquoi : un espace ou un retour à la ligne collé avec l'adresse, un `user@host`,
/// un `host:port` ou une adresse IPv6 entre crochets donnaient une résolution DNS
/// ou une authentification qui échouait alors que les informations semblaient justes.

/// Cible normalisée, prête à être utilisée par le client SSH.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// Nom d'hôte ou adresse IP, sans crochets ni espaces.
    pub host: String,
    pub port: u16,
    pub user: String,
}

/// Raison pour laquelle la cible est inutilisable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetError {
    EmptyHost,
    EmptyUser,
}

/// Port SSH par défaut.
pub const DEFAULT_PORT: u16 = 22;

/// Caractères invisibles qui arrivent avec un copier-coller (BOM, espaces de largeur nulle).
const INVISIBLE: &[char] = &['\u{feff}', '\u{200b}', '\u{200c}', '\u{200d}', '\u{2060}'];

/// Supprime espaces, retours à la ligne et caractères invisibles aux extrémités.
pub fn clean(s: &str) -> String {
    s.chars().filter(|c| !INVISIBLE.contains(c)).collect::<String>().trim().to_string()
}

/// Retire uniquement les fins de ligne d'un secret collé : les espaces d'un mot de passe
/// sont significatifs et ne doivent pas être touchés.
pub fn clean_secret(s: &str) -> String {
    s.trim_end_matches(['\r', '\n']).to_string()
}

/// Nom d'utilisateur local, utilisé quand le formulaire n'en indique aucun
/// (comportement d'OpenSSH). Jamais écrit dans les journaux.
pub fn local_user() -> Option<String> {
    ["USER", "USERNAME"].iter().find_map(|k| std::env::var(k).ok()).map(|u| clean(&u)).filter(|u| !u.is_empty())
}

/// Découpe `[user@]host[:port]` (IPv6 : `[::1]:2222` ou adresse nue) en parties.
fn split_host(raw: &str) -> (Option<String>, String, Option<u16>) {
    let raw = raw.strip_prefix("ssh://").unwrap_or(raw);
    let raw = raw.trim_end_matches('/');
    // L'utilisateur est avant le dernier '@' (un nom peut contenir '@', pas un hôte).
    let (user, rest) = match raw.rsplit_once('@') {
        Some((u, r)) if !u.is_empty() => (Some(u.to_string()), r),
        _ => (None, raw),
    };
    if let Some(inner) = rest.strip_prefix('[') {
        // Forme entre crochets : [adresse] ou [adresse]:port.
        if let Some((addr, after)) = inner.split_once(']') {
            let port = after.strip_prefix(':').and_then(|p| p.parse().ok());
            return (user, addr.to_string(), port);
        }
    }
    // Exactement un ':' suivi de chiffres = host:port ; plusieurs ':' = IPv6 nue.
    if rest.matches(':').count() == 1 {
        if let Some((h, p)) = rest.split_once(':') {
            if let Ok(port) = p.parse::<u16>() {
                return (user, h.to_string(), Some(port));
            }
        }
    }
    (user, rest.to_string(), None)
}

/// Normalise les champs du formulaire. `default_user` est le repli quand aucun
/// utilisateur n'est saisi (paramètre pour que la fonction reste testable).
pub fn normalize(
    host: &str,
    port: u16,
    user: &str,
    default_user: Option<&str>,
) -> Result<Target, TargetError> {
    let (embedded_user, host, embedded_port) = split_host(&clean(host));
    let host = clean(&host);
    if host.is_empty() {
        return Err(TargetError::EmptyHost);
    }
    // Le champ « Utilisateur » prime sur un `user@` collé dans l'hôte.
    let user = Some(clean(user))
        .filter(|u| !u.is_empty())
        .or_else(|| embedded_user.map(|u| clean(&u)).filter(|u| !u.is_empty()))
        .or_else(|| default_user.map(str::to_string))
        .ok_or(TargetError::EmptyUser)?;
    // Un port explicite dans l'hôte n'est utilisé que si le champ Port est resté par défaut.
    let port = match (port, embedded_port) {
        (0, Some(p)) | (DEFAULT_PORT, Some(p)) => p,
        (0, None) => DEFAULT_PORT,
        (p, _) => p,
    };
    Ok(Target { host, port, user })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(host: &str, port: u16, user: &str) -> Result<Target, TargetError> {
        normalize(host, port, user, None)
    }

    #[test]
    fn trims_whitespace_and_invisible_chars() {
        let t = n("  srv.example.org \r\n", 22, "\u{feff} alice ").unwrap();
        assert_eq!((t.host.as_str(), t.user.as_str()), ("srv.example.org", "alice"));
    }

    #[test]
    fn user_at_host_is_split() {
        let t = n("bob@10.0.0.5", 22, "").unwrap();
        assert_eq!((t.host.as_str(), t.user.as_str()), ("10.0.0.5", "bob"));
        // Le champ Utilisateur l'emporte.
        assert_eq!(n("bob@10.0.0.5", 22, "carol").unwrap().user, "carol");
    }

    #[test]
    fn host_port_and_ipv6_forms() {
        assert_eq!(n("h.example:2222", 22, "u").unwrap().port, 2222);
        assert_eq!(n("h.example:2222", 2200, "u").unwrap().port, 2200);
        let t = n("[::1]:2022", 22, "u").unwrap();
        assert_eq!((t.host.as_str(), t.port), ("::1", 2022));
        let t = n("[fe80::1]", 22, "u").unwrap();
        assert_eq!((t.host.as_str(), t.port), ("fe80::1", 22));
        // IPv6 nue : les ':' ne sont pas un port.
        let t = n("2001:db8::7", 22, "u").unwrap();
        assert_eq!((t.host.as_str(), t.port), ("2001:db8::7", 22));
        assert_eq!(n("ssh://u2@h.example/", 22, "").unwrap().host, "h.example");
    }

    #[test]
    fn empty_fields_are_reported() {
        assert_eq!(n("   ", 22, "u"), Err(TargetError::EmptyHost));
        assert_eq!(n("h", 22, " "), Err(TargetError::EmptyUser));
        assert_eq!(normalize("h", 0, "", Some("local")).unwrap().user, "local");
        assert_eq!(n("h", 0, "u").unwrap().port, DEFAULT_PORT);
    }

    #[test]
    fn secret_only_loses_line_endings() {
        assert_eq!(clean_secret(" pa ss \r\n"), " pa ss ");
    }
}
