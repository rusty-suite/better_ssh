//! Clé locale du « profil non verrouillé » (aucun mot de passe maître).
//!
//! Pourquoi : sans mot de passe maître, les secrets (mots de passe, phrases secrètes)
//! doivent quand même être conservés, mais jamais en clair sur le disque. Une clé
//! aléatoire de 256 bits chiffre le coffre ; elle est elle-même liée à l'utilisateur :
//! - Windows : DPAPI (`CryptProtectData`), déchiffrable seulement par ce compte ;
//! - autres systèmes : fichier en mode 0600 (protection par permissions uniquement).
//!
//! Format du fichier `local.key` : 1 octet de type (1 = DPAPI, 0 = brut) + contenu.
use anyhow::{bail, Context, Result};
use rand::RngCore;
use std::path::Path;

const FILE_NAME: &str = "local.key";
const KIND_RAW: u8 = 0;
const KIND_DPAPI: u8 = 1;

/// Lit (ou crée au premier usage) la clé locale du dossier `dir`.
/// Ne régénère jamais une clé illisible : cela rendrait les secrets existants perdus.
pub fn load_or_create(dir: &Path) -> Result<[u8; 32]> {
    let path = dir.join(FILE_NAME);
    if path.is_file() {
        let blob = std::fs::read(&path).context("lecture de local.key")?;
        let (kind, body) = blob.split_first().context("local.key vide")?;
        let raw = match *kind {
            KIND_DPAPI => unprotect(body)?,
            KIND_RAW => body.to_vec(),
            _ => bail!("format de local.key inconnu"),
        };
        return <[u8; 32]>::try_from(raw.as_slice()).map_err(|_| anyhow::anyhow!("local.key invalide"));
    }
    std::fs::create_dir_all(dir)?;
    let mut key = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut key);
    let (kind, body) = match protect(&key) {
        Some(b) => (KIND_DPAPI, b),
        None => (KIND_RAW, key.to_vec()),
    };
    let mut blob = vec![kind];
    blob.extend_from_slice(&body);
    write_private(&path, &blob)?;
    Ok(key)
}

/// Vrai si un fichier de clé locale existe déjà dans `dir`.
pub fn exists(dir: &Path) -> bool {
    dir.join(FILE_NAME).is_file()
}

#[cfg(unix)]
fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?;
    f.write_all(data)?;
    Ok(())
}

#[cfg(not(unix))]
fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    std::fs::write(path, data)?;
    Ok(())
}

#[cfg(windows)]
pub(crate) fn protect(data: &[u8]) -> Option<Vec<u8>> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CryptProtectData, CRYPT_INTEGER_BLOB};
    // SAFETY : les blobs pointent sur des tampons valides le temps de l'appel ; le tampon
    // de sortie alloué par DPAPI est copié puis libéré avec LocalFree.
    unsafe {
        let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        let ok = CryptProtectData(&input, std::ptr::null(), std::ptr::null(), std::ptr::null(), std::ptr::null(), 0, &mut out);
        if ok == 0 || out.pbData.is_null() {
            return None;
        }
        let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData as _);
        Some(v)
    }
}

#[cfg(not(windows))]
pub(crate) fn protect(_data: &[u8]) -> Option<Vec<u8>> {
    None
}

#[cfg(windows)]
pub(crate) fn unprotect(data: &[u8]) -> Result<Vec<u8>> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CryptUnprotectData, CRYPT_INTEGER_BLOB};
    // SAFETY : même contrat que `protect`.
    unsafe {
        let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        let ok = CryptUnprotectData(&input, std::ptr::null_mut(), std::ptr::null(), std::ptr::null(), std::ptr::null(), 0, &mut out);
        if ok == 0 || out.pbData.is_null() {
            bail!("DPAPI : clé locale illisible (autre compte Windows ou autre machine ?)");
        }
        let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData as _);
        Ok(v)
    }
}

#[cfg(not(windows))]
pub(crate) fn unprotect(_data: &[u8]) -> Result<Vec<u8>> {
    bail!("clé locale protégée par DPAPI : lisible uniquement sous Windows")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn la_cle_est_stable_et_pas_en_clair_sous_windows() {
        let d = tempfile::tempdir().unwrap();
        let a = load_or_create(d.path()).unwrap();
        let b = load_or_create(d.path()).unwrap();
        assert_eq!(a, b);
        let blob = std::fs::read(d.path().join(FILE_NAME)).unwrap();
        #[cfg(windows)]
        {
            assert_eq!(blob[0], KIND_DPAPI);
            assert!(!blob.windows(32).any(|w| w == a));
        }
        #[cfg(not(windows))]
        assert_eq!(blob[0], KIND_RAW);
    }

    #[cfg(windows)]
    #[test]
    fn dpapi_aller_retour() {
        let secret = b"phrase secrete de test 0123456789";
        let blob = protect(secret).unwrap();
        assert!(!blob.windows(secret.len()).any(|w| w == secret));
        assert_eq!(unprotect(&blob).unwrap(), secret);
    }

    #[test]
    fn cle_illisible_n_est_pas_regeneree() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join(FILE_NAME), [9u8, 1, 2]).unwrap();
        assert!(load_or_create(d.path()).is_err());
        assert_eq!(std::fs::read(d.path().join(FILE_NAME)).unwrap(), vec![9u8, 1, 2]);
    }
}
