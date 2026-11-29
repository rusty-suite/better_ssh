//! Décision de mise à jour du secret (mot de passe / phrase secrète) d'un profil.
//!
//! Pourquoi : le formulaire n'affiche jamais le secret enregistré (ni sa longueur) ; il
//! montre seulement des points de remplissage. Ce qui est saisi décide de l'écriture :
//! rien saisi = le secret du coffre n'est pas touché (pas de réécriture).

/// Points affichés quand un secret est déjà enregistré : longueur fixe, sans lien avec
/// la longueur réelle du secret.
pub const SECRET_PLACEHOLDER: &str = "\u{25CF}\u{25CF}\u{25CF}\u{25CF}\u{25CF}\u{25CF}\u{25CF}\u{25CF}";

/// Action à appliquer au secret enregistré à la validation du formulaire.
#[derive(Debug, PartialEq, Eq)]
pub enum SecretUpdate<'a> {
    /// Ne rien écrire : le secret du coffre reste tel quel.
    Keep,
    /// Remplacer par la nouvelle valeur saisie.
    Replace(&'a str),
    /// Supprimer le secret enregistré (action « Effacer »).
    Clear,
}

/// `typed` = saisie du formulaire, `clear_requested` = bouton « Effacer » utilisé.
/// Une saisie non vide l'emporte toujours sur l'effacement (jamais de perte silencieuse).
pub fn secret_update(typed: &str, clear_requested: bool) -> SecretUpdate<'_> {
    if !typed.is_empty() {
        SecretUpdate::Replace(typed)
    } else if clear_requested {
        SecretUpdate::Clear
    } else {
        SecretUpdate::Keep
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn champ_intact_conserve_le_secret() {
        assert_eq!(secret_update("", false), SecretUpdate::Keep);
    }

    #[test]
    fn saisie_remplace_et_prime_sur_effacer() {
        assert_eq!(secret_update("nouveau", false), SecretUpdate::Replace("nouveau"));
        assert_eq!(secret_update("nouveau", true), SecretUpdate::Replace("nouveau"));
    }

    #[test]
    fn effacer_supprime() {
        assert_eq!(secret_update("", true), SecretUpdate::Clear);
    }

    #[test]
    fn les_points_ne_revelent_pas_la_longueur() {
        assert_eq!(SECRET_PLACEHOLDER.chars().count(), 8);
    }
}
