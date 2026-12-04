/// Table touche -> octets envoyés au terminal distant (séquences xterm).
///
/// Fonction pure (sans egui::Ui) pour être testée : le widget terminal envoie chaque
/// touche immédiatement au canal SSH, le serveur gère l'écho et l'édition de ligne.
/// Les caractères imprimables arrivent par `Event::Text` ; ici seules les touches
/// spéciales et les combinaisons Ctrl sont traduites.
use egui::{Key, Modifiers};

const ESC: u8 = 0x1b;

/// Paramètre de modificateur xterm : 1 + Maj(1) + Alt(2) + Ctrl(4). 1 = aucun.
fn modifier_param(m: Modifiers) -> u8 {
    1 + m.shift as u8 + 2 * m.alt as u8 + 4 * m.ctrl as u8
}

/// `ESC [ <final>` ou, avec modificateurs, `ESC [ 1 ; <m> <final>`.
fn csi_letter(letter: u8, m: Modifiers) -> Vec<u8> {
    match modifier_param(m) {
        1 => vec![ESC, b'[', letter],
        p => format!("\x1b[1;{p}{}", letter as char).into_bytes(),
    }
}

/// `ESC [ <n> ~` ou, avec modificateurs, `ESC [ <n> ; <m> ~`.
fn csi_tilde(n: u8, m: Modifiers) -> Vec<u8> {
    match modifier_param(m) {
        1 => format!("\x1b[{n}~").into_bytes(),
        p => format!("\x1b[{n};{p}~").into_bytes(),
    }
}

/// Octets à envoyer pour `key` avec les modificateurs `m`.
/// `app_cursor` : mode « curseur d'application » (DECCKM), activé par vim, less, etc.
/// `None` : touche gérée ailleurs (texte imprimable, raccourcis du terminal).
pub fn key_bytes(key: Key, m: Modifiers, app_cursor: bool) -> Option<Vec<u8>> {
    let plain = modifier_param(m) == 1;
    let arrow = |l: u8| {
        if app_cursor && plain { vec![ESC, b'O', l] } else { csi_letter(l, m) }
    };
    let bytes = match key {
        Key::Enter => if m.alt { vec![ESC, b'\r'] } else { vec![b'\r'] },
        Key::Escape => vec![ESC],
        Key::Tab => if m.shift { vec![ESC, b'[', b'Z'] } else { vec![b'\t'] },
        // DEL (0x7f) : ce qu'envoient les terminaux modernes ; Ctrl+Retour arrière = ^H.
        Key::Backspace => match (m.ctrl, m.alt) {
            (true, _) => vec![0x08],
            (_, true) => vec![ESC, 0x7f],
            _ => vec![0x7f],
        },
        Key::Delete => csi_tilde(3, m),
        Key::Insert => csi_tilde(2, m),
        Key::PageUp => csi_tilde(5, m),
        Key::PageDown => csi_tilde(6, m),
        Key::ArrowUp => arrow(b'A'),
        Key::ArrowDown => arrow(b'B'),
        Key::ArrowRight => arrow(b'C'),
        Key::ArrowLeft => arrow(b'D'),
        Key::Home => arrow(b'H'),
        Key::End => arrow(b'F'),
        Key::F1 => f_low(b'P', m),
        Key::F2 => f_low(b'Q', m),
        Key::F3 => f_low(b'R', m),
        Key::F4 => f_low(b'S', m),
        Key::F5 => csi_tilde(15, m),
        Key::F6 => csi_tilde(17, m),
        Key::F7 => csi_tilde(18, m),
        Key::F8 => csi_tilde(19, m),
        Key::F9 => csi_tilde(20, m),
        Key::F10 => csi_tilde(21, m),
        Key::F11 => csi_tilde(23, m),
        Key::F12 => csi_tilde(24, m),
        _ => return ctrl_char(key, m).map(|c| vec![c]),
    };
    Some(bytes)
}

/// F1 à F4 : `ESC O P..S`, ou `ESC [ 1 ; m P..S` avec modificateurs.
fn f_low(letter: u8, m: Modifiers) -> Vec<u8> {
    if modifier_param(m) == 1 { vec![ESC, b'O', letter] } else { csi_letter(letter, m) }
}

/// Ctrl + lettre = code de contrôle 1..=26 ; quelques signes (Ctrl+[ = ESC, etc.).
/// Ctrl+Maj+lettre est réservé aux raccourcis du terminal (copier/coller) et
/// Ctrl+Alt est le AltGr de Windows (caractères saisis par `Event::Text`) : `None`.
fn ctrl_char(key: Key, m: Modifiers) -> Option<u8> {
    if !m.ctrl || m.shift || m.alt {
        return None;
    }
    let letter = key.name();
    if letter.len() == 1 && letter.as_bytes()[0].is_ascii_uppercase() {
        return Some(letter.as_bytes()[0] - b'A' + 1);
    }
    match key {
        Key::Space => Some(0),
        Key::OpenBracket => Some(0x1b),
        Key::Backslash => Some(0x1c),
        Key::CloseBracket => Some(0x1d),
        Key::Slash => Some(0x1f),
        _ => None,
    }
}

/// Texte saisi -> octets. Alt (sans Ctrl, qui serait AltGr) préfixe ESC ; les caractères
/// de contrôle que egui peut y glisser (tabulation, retour chariot) sont gérés par les touches.
pub fn text_bytes(text: &str, m: Modifiers) -> Option<Vec<u8>> {
    let text: String = text.chars().filter(|c| !c.is_control()).collect();
    if text.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() + 1);
    if m.alt && !m.ctrl {
        out.push(ESC);
    }
    out.extend_from_slice(text.as_bytes());
    Some(out)
}

/// Texte collé -> octets, avec le mode « bracketed paste » si l'application l'a demandé
/// (le shell reçoit alors le bloc comme un tout, sans exécuter chaque ligne).
/// Les fins de ligne deviennent CR, comme une frappe sur Entrée.
pub fn paste_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    let body = text.replace("\r\n", "\r").replace('\n', "\r");
    if bracketed {
        // Un marqueur de fin collé dans le texte permettrait de sortir du bloc : on le retire.
        let body = body.replace("\x1b[201~", "");
        let mut out = b"\x1b[200~".to_vec();
        out.extend_from_slice(body.as_bytes());
        out.extend_from_slice(b"\x1b[201~");
        out
    } else {
        body.into_bytes()
    }
}

/// Texte collé à une invite de mot de passe : jamais de marqueurs « bracketed paste » (ils
/// feraient partie du mot de passe si le mode est resté actif) et sans le saut de ligne
/// final souvent copié avec lui (il validerait aussitôt) : l'utilisateur valide lui-même.
pub fn secret_paste_bytes(text: &str) -> Vec<u8> {
    text.trim_end_matches(['\r', '\n']).replace("\r\n", "\r").replace('\n', "\r").into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Modifiers = Modifiers::NONE;
    const CTRL: Modifiers = Modifiers::CTRL;
    const SHIFT: Modifiers = Modifiers::SHIFT;
    const ALT: Modifiers = Modifiers::ALT;

    fn k(key: Key, m: Modifiers) -> Vec<u8> {
        key_bytes(key, m, false).unwrap()
    }

    #[test]
    fn editing_keys() {
        assert_eq!(k(Key::Enter, NONE), b"\r");
        assert_eq!(k(Key::Backspace, NONE), [0x7f]);
        assert_eq!(k(Key::Tab, NONE), b"\t");
        assert_eq!(k(Key::Tab, SHIFT), b"\x1b[Z");
        assert_eq!(k(Key::Escape, NONE), [0x1b]);
        assert_eq!(k(Key::Delete, NONE), b"\x1b[3~");
        assert_eq!(k(Key::PageUp, NONE), b"\x1b[5~");
        assert_eq!(k(Key::PageDown, NONE), b"\x1b[6~");
    }

    #[test]
    fn arrows_normal_and_application_mode() {
        assert_eq!(k(Key::ArrowUp, NONE), b"\x1b[A");
        assert_eq!(key_bytes(Key::ArrowUp, NONE, true).unwrap(), b"\x1bOA");
        assert_eq!(key_bytes(Key::Home, NONE, true).unwrap(), b"\x1bOH");
        assert_eq!(k(Key::End, NONE), b"\x1b[F");
        // Avec modificateur : toujours la forme CSI.
        assert_eq!(key_bytes(Key::ArrowLeft, CTRL, true).unwrap(), b"\x1b[1;5D");
        assert_eq!(k(Key::ArrowRight, ALT), b"\x1b[1;3C");
    }

    #[test]
    fn function_keys() {
        assert_eq!(k(Key::F1, NONE), b"\x1bOP");
        assert_eq!(k(Key::F4, NONE), b"\x1bOS");
        assert_eq!(k(Key::F5, NONE), b"\x1b[15~");
        assert_eq!(k(Key::F10, NONE), b"\x1b[21~");
        assert_eq!(k(Key::F12, NONE), b"\x1b[24~");
        assert_eq!(k(Key::F5, SHIFT), b"\x1b[15;2~");
        assert_eq!(k(Key::F1, CTRL), b"\x1b[1;5P");
    }

    #[test]
    fn ctrl_letters() {
        assert_eq!(k(Key::A, CTRL), [1]);
        assert_eq!(k(Key::C, CTRL), [3]);
        assert_eq!(k(Key::D, CTRL), [4]);
        assert_eq!(k(Key::Z, CTRL), [26]);
        assert_eq!(k(Key::OpenBracket, CTRL), [0x1b]);
        assert_eq!(k(Key::Space, CTRL), [0]);
        // Ctrl+Maj+lettre (copier/coller) et AltGr (Ctrl+Alt) ne produisent rien.
        assert!(key_bytes(Key::C, Modifiers::CTRL | Modifiers::SHIFT, false).is_none());
        assert!(key_bytes(Key::Q, Modifiers::CTRL | Modifiers::ALT, false).is_none());
        // Une lettre seule passe par Event::Text.
        assert!(key_bytes(Key::A, NONE, false).is_none());
    }

    #[test]
    fn text_with_alt_gets_escape_prefix() {
        assert_eq!(text_bytes("é", NONE).unwrap(), "é".as_bytes());
        assert_eq!(text_bytes("b", ALT).unwrap(), b"\x1bb");
        assert_eq!(text_bytes("@", Modifiers::CTRL | Modifiers::ALT).unwrap(), b"@");
        assert!(text_bytes("\t", NONE).is_none());
    }

    #[test]
    fn paste_modes() {
        assert_eq!(paste_bytes("a\r\nb\nc", false), b"a\rb\rc");
        assert_eq!(paste_bytes("ls", true), b"\x1b[200~ls\x1b[201~");
        assert_eq!(paste_bytes("x\x1b[201~y", true), b"\x1b[200~xy\x1b[201~");
        assert_eq!(secret_paste_bytes("S3cret!\r\n"), b"S3cret!");
        assert_eq!(secret_paste_bytes("motdepasse\n"), b"motdepasse");
    }
}
