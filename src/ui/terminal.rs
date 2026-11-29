/// Widget terminal interactif.
/// Parse les séquences ANSI/VT100 et affiche le texte avec les couleurs correspondantes.
/// La saisie est gérée par un champ de texte egui en bas du panneau.
use crate::i18n::Lang;
use egui::{Color32, FontId, Key, Modifiers, ScrollArea, Ui};
use std::collections::VecDeque;

// ─── Constantes ───────────────────────────────────────────────────────────────

const MAX_LINES: usize = 10_000;

/// Taille du PTY avant que le widget ait été mesuré (colonnes, lignes).
pub const DEFAULT_PTY_SIZE: (u32, u32) = (80, 24);

/// Largeur d'une tabulation (colonnes), comme les terminaux standards.
const TAB_WIDTH: usize = 8;

/// Mots qui signalent une invite de secret (en minuscules, langues de l'application).
const SECRET_WORDS: &[&str] = &["password", "passphrase", "mot de passe", "passwort", "passwd", "parola d'ordine", "password for"];

/// Largeur réservée à la barre de défilement dans le calcul des colonnes.
const SCROLLBAR_PX: f32 = 16.0;

/// Nombre maximal de commandes dans l'historique de session (par onglet).
const MAX_SESSION_HISTORY: usize = 50;

/// Préréglages de taille de police : identifiant stable (stocké dans la config)
/// et taille en points. Le libellé affiché vient de `Lang::font_preset_label`.
pub const FONT_PRESETS: &[(&str, f32)] = &[
    ("tiny",         9.0),
    ("small",       11.0),
    ("normal",      13.0),
    ("comfortable", 15.0),
    ("large",       18.0),
    ("huge",        22.0),
];

// ─── Structures de rendu ──────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct TermLine {
    pub spans: Vec<TermSpan>,
}

#[derive(Debug, Clone)]
pub struct TermSpan {
    pub text: String,
    pub fg: Color32,
    pub bg: Option<Color32>,
    pub bold: bool,
}

impl Default for TermSpan {
    fn default() -> Self {
        Self {
            text: String::new(),
            fg: Color32::from_rgb(204, 204, 204),
            bg: None,
            bold: false,
        }
    }
}

// ─── Transfert de fichier par glisser-déposer ─────────────────────────────────

#[derive(Clone)]
pub struct PendingUpload {
    pub filename: String,
    pub content: Vec<u8>,
    pub remote_path: String,
}

// ─── État du terminal ─────────────────────────────────────────────────────────

pub struct TerminalState {
    pub lines: Vec<TermLine>,
    pub input: String,
    pub font_size: f32,
    pub scroll_to_bottom: bool,
    pub show_history_search: bool,
    pub history_search_query: String,
    /// Dernier texte copié depuis la sortie du terminal (sélection souris + Ctrl+C).
    pub selected_text: String,
    /// Contenu du presse-papiers système (mis à jour au clic droit pour le menu "Coller").
    pub clipboard_mirror: String,
    /// Fichier glissé-déposé en attente de confirmation.
    pub dropped_file: Option<PendingUpload>,
    /// Upload confirmé, prêt à être envoyé par l'appelant.
    pub upload_confirmed: Option<PendingUpload>,

    /// Historique de session (max 50 commandes). Index 0 = la plus récente.
    pub session_history: VecDeque<String>,
    /// true = liste déroulante de l'historique visible (recherche textuelle).
    pub show_history_dropdown: bool,
    /// Index sélectionné dans la liste filtrée du dropdown.
    pub history_dropdown_idx: Option<usize>,
    /// Index de navigation dans l'historique via flèches Haut/Bas.
    /// None = saisie courante, Some(0) = commande la plus récente, Some(n) = n-ième.
    pub history_nav_idx: Option<usize>,
    /// Texte saisi avant d'entrer en navigation historique (restauré avec flèche Bas).
    pub history_nav_saved: String,
    /// true si le champ de saisie invisible avait le focus à la frame précédente.
    /// Permet de ne consommer les touches que quand le terminal est actif.
    pub input_focused: bool,
    /// true = le shell distant gère le buffer (après Tab ou Ctrl+touche).
    /// Chaque touche est alors envoyée directement au serveur sans buffering local.
    pub server_managed: bool,
    /// Écho local des caractères tapés en mode server_managed, effacé dès que le
    /// serveur répond (via feed). Permet un retour visuel immédiat sans attendre
    /// l'aller-retour réseau.
    pub server_mode_echo: String,
    /// Taille du terminal (colonnes, lignes) déduite de la zone visible et de la police ;
    /// recalculée à chaque image par `render`.
    pub pty_size: (u32, u32),
    /// Dernière taille communiquée au serveur (PTY ou `window-change`).
    pub sent_size: (u32, u32),
    /// Levé à true quand une commande est ajoutée à session_history.
    /// L'app lit ce flag pour sauvegarder l'historique dans le vault chiffré.
    pub pending_history_save: bool,
    /// Demande de déplacement du curseur TextEdit en fin de texte.
    /// Levé après toute modification programmatique de `input` (navigation historique).
    cursor_to_end: bool,
    /// Position du curseur en caractères Unicode dans `input` (0 = début).
    /// Mise à jour chaque frame après rendu du TextEdit ; utilisée pour l'affichage.
    cursor_char_pos: usize,

    // ── État interne du parseur ANSI ────────────────────────────────────────
    /// Octets reçus mais pas encore parsés (séquences incomplètes).
    ansi_buf: Vec<u8>,
    current_fg: Color32,
    current_bg: Option<Color32>,
    current_bold: bool,
    current_line: Vec<TermSpan>,
}

impl TerminalState {
    pub fn new() -> Self {
        Self {
            lines: vec![TermLine { spans: vec![] }],
            input: String::new(),
            font_size: 13.0,
            scroll_to_bottom: true,
            show_history_search: false,
            history_search_query: String::new(),
            selected_text: String::new(),
            clipboard_mirror: String::new(),
            dropped_file: None,
            upload_confirmed: None,
            session_history: VecDeque::new(),
            show_history_dropdown: false,
            history_dropdown_idx: None,
            history_nav_idx: None,
            history_nav_saved: String::new(),
            input_focused: false,
            server_managed: false,
            server_mode_echo: String::new(),
            pty_size: DEFAULT_PTY_SIZE,
            sent_size: DEFAULT_PTY_SIZE,
            pending_history_save: false,
            cursor_to_end: false,
            cursor_char_pos: 0,
            ansi_buf: Vec::new(),
            current_fg: Color32::from_rgb(204, 204, 204),
            current_bg: None,
            current_bold: false,
            current_line: Vec::new(),
        }
    }

    pub fn feed(&mut self, data: &[u8]) {
        // Le serveur a répondu → son écho est désormais affiché dans current_line.
        // L'écho local en mode server_managed est effacé pour éviter le doublon.
        self.server_mode_echo.clear();
        self.ansi_buf.extend_from_slice(data);
        self.process_buffer();
    }

    /// true si la ligne en cours est une invite de mot de passe (sudo, su, passphrase…) :
    /// la saisie locale est alors masquée et n'entre pas dans l'historique.
    pub fn secret_prompt(&self) -> bool {
        let text: String = self.current_line.iter().map(|s| s.text.as_str()).collect::<String>().to_lowercase();
        let text = text.trim_end();
        text.ends_with(':') && SECRET_WORDS.iter().any(|w| text.contains(w))
    }

    fn push_char(&mut self, ch: char) {
        if let Some(span) = self.current_line.last_mut() {
            if span.fg == self.current_fg
                && span.bg == self.current_bg
                && span.bold == self.current_bold
            {
                span.text.push(ch);
                return;
            }
        }
        self.current_line.push(TermSpan {
            text: ch.to_string(),
            fg: self.current_fg,
            bg: self.current_bg,
            bold: self.current_bold,
        });
    }

    fn newline(&mut self) {
        let spans = std::mem::take(&mut self.current_line);
        self.lines.push(TermLine { spans });
        if self.lines.len() > MAX_LINES {
            self.lines.remove(0);
        }
        self.scroll_to_bottom = true;
    }

    fn process_buffer(&mut self) {
        let mut i = 0;
        while i < self.ansi_buf.len() {
            let b = self.ansi_buf[i];
            match b {
                b'\r' => {
                    // Lookahead : \r\n = fin de ligne normale (le \n gèrera le saut).
                    //              \r seul = retour au début de ligne (écrasement en place).
                    if i + 1 < self.ansi_buf.len() {
                        if self.ansi_buf[i + 1] != b'\n' {
                            // Retour chariot seul : on efface la ligne courante pour
                            // que le prochain contenu la remplace (indicateurs de progression).
                            self.current_line.clear();
                        }
                        i += 1;
                    } else {
                        // Dernier octet du buffer : on ne sait pas si un \n suit.
                        // On attend le prochain chunk plutôt que de décider à l'aveugle.
                        break;
                    }
                }
                b'\n' => { self.newline(); i += 1; }
                b'\x08' => {
                    if let Some(span) = self.current_line.last_mut() {
                        span.text.pop();
                    }
                    i += 1;
                }
                0x07 => { i += 1; } // BEL → ignoré silencieusement
                0x0e | 0x0f => { i += 1; } // SO/SI (shift charset) → ignoré
                0x1b => {
                    if i + 1 >= self.ansi_buf.len() { break; }
                    match self.ansi_buf[i + 1] {
                        b'[' => {
                            let start = i + 2;
                            let mut end = start;
                            // Les paramètres CSI sont des chiffres, ';', '?' et ' '.
                            // Octet final d'une séquence CSI : 0x40..=0x7E (lettres, `~`, `@`…).
                            while end < self.ansi_buf.len()
                                && !(0x40..=0x7E).contains(&self.ansi_buf[end])
                            {
                                end += 1;
                            }
                            if end >= self.ansi_buf.len() { break; }
                            let cmd = self.ansi_buf[end] as char;
                            let params_str = std::str::from_utf8(&self.ansi_buf[start..end])
                                .unwrap_or("")
                                .to_string();
                            match cmd {
                                'm' => self.apply_sgr(&params_str),
                                // Erase in Line (K) : le curseur est toujours en fin de ligne
                                // (pas de grille), donc « du curseur à la fin » (0) ne change
                                // rien ; seul « toute la ligne » (2) efface.
                                'K' => {
                                    if params_str == "2" { self.current_line.clear(); }
                                }
                                // Erase Display (J) : \e[2J = clear screen complet.
                                'J' => {
                                    let n: u32 = params_str
                                        .trim_start_matches('?')
                                        .parse().unwrap_or(0);
                                    if n >= 2 {
                                        self.lines.clear();
                                    }
                                    self.current_line.clear();
                                }
                                _ => {} // autres séquences CSI ignorées silencieusement
                            }
                            i = end + 1;
                        }
                        b']' => {
                            // OSC (Operating System Command) : ESC ] ... BEL | ESC-backslash
                            // Utilisé par le shell pour mettre à jour le titre de la fenêtre.
                            // On consomme tout jusqu'au terminateur sans rien afficher.
                            let mut end = i + 2;
                            let found = loop {
                                if end >= self.ansi_buf.len() { break false; }
                                if self.ansi_buf[end] == 0x07 {
                                    // BEL termine l'OSC.
                                    end += 1;
                                    break true;
                                }
                                if self.ansi_buf[end] == 0x1b
                                    && end + 1 < self.ansi_buf.len()
                                    && self.ansi_buf[end + 1] == b'\\'
                                {
                                    // ST (ESC \) termine l'OSC.
                                    end += 2;
                                    break true;
                                }
                                end += 1;
                            };
                            if found {
                                i = end;
                            } else {
                                break; // séquence incomplète → attend plus de données
                            }
                        }
                        b'(' | b')' | b'*' | b'+' => {
                            // Désignation de jeu de caractères : ESC ( G — 3 octets.
                            if i + 2 < self.ansi_buf.len() { i += 3; } else { break; }
                        }
                        _ => { i += 2; } // ESC + octet inconnu → ignore les deux
                    }
                }
                b'\t' => {
                    // Prochaine tabulation (multiple de 8) d'après la longueur de la ligne.
                    let col: usize = self.current_line.iter().map(|s| s.text.chars().count()).sum();
                    for _ in 0..(TAB_WIDTH - col % TAB_WIDTH) { self.push_char(' '); }
                    i += 1;
                }
                0x20..=0x7E => {
                    self.push_char(b as char);
                    i += 1;
                }
                0xC0..=0xDF => {
                    if i + 2 > self.ansi_buf.len() { break; }
                    let s = std::str::from_utf8(&self.ansi_buf[i..i + 2])
                        .unwrap_or("\u{FFFD}").to_string();
                    for ch in s.chars() { self.push_char(ch); }
                    i += 2;
                }
                0xE0..=0xEF => {
                    if i + 3 > self.ansi_buf.len() { break; }
                    let s = std::str::from_utf8(&self.ansi_buf[i..i + 3])
                        .unwrap_or("\u{FFFD}").to_string();
                    for ch in s.chars() { self.push_char(ch); }
                    i += 3;
                }
                0xF0..=0xF7 => {
                    if i + 4 > self.ansi_buf.len() { break; }
                    let s = std::str::from_utf8(&self.ansi_buf[i..i + 4])
                        .unwrap_or("\u{FFFD}").to_string();
                    for ch in s.chars() { self.push_char(ch); }
                    i += 4;
                }
                _ => { i += 1; }
            }
        }
        self.ansi_buf.drain(..i);
    }

    fn apply_sgr(&mut self, params: &str) {
        let codes: Vec<u16> = params
            .split(|c| c == ';' || c == ':')
            .map(|s| s.parse().unwrap_or(0))
            .collect();

        let mut j = 0;
        while j < codes.len() {
            match codes[j] {
                0 => self.reset_attrs(),
                1 => self.current_bold = true,
                22 => self.current_bold = false,
                n @ 30..=37 => self.current_fg = ansi_color(n - 30, false),
                39 => self.current_fg = DEFAULT_FG,
                n @ 40..=47 => self.current_bg = Some(ansi_color(n - 40, false)),
                49 => self.current_bg = None,
                n @ 90..=97 => self.current_fg = ansi_color(n - 90, true),
                n @ 100..=107 => self.current_bg = Some(ansi_color(n - 100, true)),
                // 38/48 ; 5 ; n (palette 256) ou ; 2 ; r ; g ; b (couleur vraie).
                n @ (38 | 48) => {
                    let color = match (codes.get(j + 1), codes.get(j + 2)) {
                        (Some(5), Some(&idx)) => { j += 2; Some(palette_256(idx as u8)) }
                        (Some(2), Some(_)) if j + 4 < codes.len() => {
                            let c = Color32::from_rgb(codes[j + 2] as u8, codes[j + 3] as u8, codes[j + 4] as u8);
                            j += 4;
                            Some(c)
                        }
                        _ => None,
                    };
                    if let Some(c) = color {
                        if n == 38 { self.current_fg = c } else { self.current_bg = Some(c) }
                    }
                }
                _ => {}
            }
            j += 1;
        }
    }

    fn reset_attrs(&mut self) {
        self.current_fg = DEFAULT_FG;
        self.current_bg = None;
        self.current_bold = false;
    }
}

// ─── Couleurs ANSI ────────────────────────────────────────────────────────────

const DEFAULT_FG: Color32 = Color32::from_rgb(204, 204, 204);

/// Couleur ANSI standard (0..=7), normale ou vive.
fn ansi_color(n: u16, bright: bool) -> Color32 {
    const NORMAL: [(u8, u8, u8); 8] = [
        (0, 0, 0), (205, 49, 49), (13, 188, 121), (229, 229, 16),
        (36, 114, 200), (188, 63, 188), (17, 168, 205), (229, 229, 229),
    ];
    const BRIGHT: [(u8, u8, u8); 8] = [
        (102, 102, 102), (241, 76, 76), (35, 209, 139), (245, 245, 67),
        (59, 142, 234), (214, 112, 214), (41, 184, 219), (255, 255, 255),
    ];
    let (r, g, b) = if bright { BRIGHT } else { NORMAL }[(n as usize).min(7)];
    Color32::from_rgb(r, g, b)
}

/// Palette xterm 256 couleurs : 0-15 ANSI, 16-231 cube 6×6×6, 232-255 niveaux de gris.
fn palette_256(i: u8) -> Color32 {
    match i {
        0..=7 => ansi_color(i as u16, false),
        8..=15 => ansi_color(i as u16 - 8, true),
        16..=231 => {
            let v = i - 16;
            let level = |n: u8| if n == 0 { 0 } else { 55 + n * 40 };
            Color32::from_rgb(level(v / 36), level(v / 6 % 6), level(v % 6))
        }
        _ => {
            let g = 8 + (i - 232) * 10;
            Color32::from_rgb(g, g, g)
        }
    }
}

// ─── Helpers historique ───────────────────────────────────────────────────────

/// Retourne la liste filtrée (newest first, index 0) selon le filtre courant.
/// Produit des String clonées pour éviter les problèmes de durée de vie.
fn build_filtered_history(history: &VecDeque<String>, filter: &str) -> Vec<String> {
    let f = filter.trim().to_lowercase();
    history.iter()
        .filter(|e| f.is_empty() || e.to_lowercase().contains(&f))
        .cloned()
        .collect()
}

/// Pousse une commande dans l'historique de session (déduplique les consécutifs).
/// Retourne true si la commande a été effectivement ajoutée.
fn push_session_history(history: &mut VecDeque<String>, cmd: &str) -> bool {
    let trimmed = cmd.trim();
    if trimmed.is_empty() { return false; }
    if history.front().map(String::as_str) == Some(trimmed) { return false; }
    history.push_front(trimmed.to_string());
    if history.len() > MAX_SESSION_HISTORY {
        history.pop_back();
    }
    true
}

// ─── Helpers édition ─────────────────────────────────────────────────────────

/// Supprime le dernier mot du buffer local (équivalent readline Ctrl+W).
/// Respecte les guillemets : efface jusqu'à l'espace non-quoté précédent.
fn delete_last_word(input: &mut String) {
    let chars: Vec<char> = input.chars().collect();
    if chars.is_empty() { return; }

    // Ignore les espaces trailing.
    let mut end = chars.len();
    while end > 0 && chars[end - 1] == ' ' {
        end -= 1;
    }
    if end == 0 { input.clear(); return; }

    // Recule jusqu'au premier espace non précédé d'un backslash ou hors guillemets.
    let mut i = end;
    let mut in_single = false;
    let mut in_double = false;
    // Rescan depuis le début pour connaître l'état des guillemets à position `end`.
    let mut j = 0;
    while j < end {
        match chars[j] {
            '\'' if !in_double => in_single = !in_single,
            '"'  if !in_single => in_double = !in_double,
            '\\' if j + 1 < end => { j += 1; } // skip escaped char
            _ => {}
        }
        j += 1;
    }
    // Recule sur le mot (espaces non-quotés = délimiteurs).
    while i > 0 {
        let c = chars[i - 1];
        if c == ' ' && !in_single && !in_double { break; }
        i -= 1;
    }

    *input = chars[..i].iter().collect();
}

/// Extrait la commande tapée depuis le contenu affiché de la ligne courante.
/// La ligne inclut le prompt shell (`user@host:~$ cmd`) ; on cherche le dernier
/// marqueur de prompt connu (`$ `, `# `, `% `, `> `) et on prend tout ce qui suit.
fn extract_cmd_from_line(spans: &[TermSpan]) -> Option<String> {
    let text: String = spans.iter().map(|s| s.text.as_str()).collect();
    let text = text.trim_end(); // retire l'espace trailing éventuel ajouté par readline
    // Cherche la position la plus à droite parmi les marqueurs de prompt courants.
    let markers = ["$ ", "# ", "% ", "> "];
    let best = markers.iter().filter_map(|m| {
        text.rfind(m).map(|pos| pos + m.len())
    }).max();
    if let Some(start) = best {
        let cmd = text[start..].trim().to_string();
        if !cmd.is_empty() { return Some(cmd); }
    }
    // Aucun marqueur : retourne la ligne entière trimée (prompt inconnu).
    let fallback = text.trim().to_string();
    if !fallback.is_empty() { Some(fallback) } else { None }
}

// ─── Rendu egui ──────────────────────────────────────────────────────────────

/// Retourne les octets à envoyer au serveur SSH si l'utilisateur a validé une saisie,
/// `None` sinon (pas de saisie cette frame).
/// `modal_open` : si true, le terminal ne vole pas le focus (un dialogue est ouvert).
pub fn render(state: &mut TerminalState, ui: &mut Ui, modal_open: bool, lang: &Lang) -> Option<Vec<u8>> {
    // Couleur de fond du terminal (inspirée du thème Dracula).
    let bg = Color32::from_rgb(20, 20, 30);

    // Octets à retourner à l'appelant pour envoi SSH.
    let mut to_send: Option<Vec<u8>> = None;

    let input_id = egui::Id::new("terminal_input_field");
    let terminal_focused = ui.ctx().memory(|m| m.has_focus(input_id));

    // ── Ctrl+Scroll : zoom police ─────────────────────────────────────────────
    let scroll_delta = ui.input(|i| i.smooth_scroll_delta.y);
    if ui.input(|i| i.modifiers.ctrl) && scroll_delta != 0.0 {
        state.font_size = (state.font_size + scroll_delta * 0.05).clamp(8.0, 32.0);
    }

    // ── Touches de contrôle (hors Ctrl+C, traité après les labels) ────────────
    // Ctrl+C est intentionnellement absent ici : il doit être évalué APRÈS
    // que les labels sélectionnables aient eu la chance de copier du texte.
    if terminal_focused {
        if ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::R)) {
            state.show_history_search = !state.show_history_search;
        } else if ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::D)) {
            to_send = Some(vec![0x04]);
        } else if ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::Z)) {
            to_send = Some(vec![0x1a]);
        } else if ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::L)) {
            to_send = Some(vec![0x0c]);
        } else if ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::U)) {
            state.input.clear();
            to_send = Some(vec![0x15]);
        } else if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowUp)) {
            to_send = Some(b"\x1b[A".to_vec());
        } else if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowDown)) {
            to_send = Some(b"\x1b[B".to_vec());
        } else if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Tab)) {
            to_send = Some(vec![0x09]);
        }
    }

    // ── Gestion des touches (avant tout widget) ──────────────────────────────
    // terminal_active inclut server_managed : même si egui a déplacé le focus
    // suite à un Tab, on continue de traiter les touches dans ce mode.
    let terminal_active = (state.input_focused || state.server_managed) && !modal_open;

    if terminal_active {
        // ── Interception du Tab ───────────────────────────────────────────────
        // On retire les événements Tab de la queue d'événements EN PREMIER,
        // avant que tout widget egui ne les voie. Cela empêche la traversée
        // de focus GUI (boutons, champs...) pendant la complétion.
        // On capture si Tab était présent pour le traiter nous-mêmes.
        let tab_pressed = ui.input_mut(|i| {
            let found = i.events.iter().any(|e| {
                matches!(e, egui::Event::Key { key: Key::Tab, pressed: true, .. })
            });
            i.events.retain(|e| match e {
                egui::Event::Key { key: Key::Tab, pressed: true, .. } => false,
                egui::Event::Text(t) if t == "\t" => false,
                _ => true,
            });
            found
        });

        if state.server_managed {
            // ── Mode piloté par le serveur ────────────────────────────────────
            // Chaque touche est envoyée directement au serveur.
            let mut raw: Vec<u8> = Vec::new();

            // Drain les Text events ; alimente server_mode_echo pour l'écho local.
            ui.input_mut(|i| i.events.retain(|e| {
                if let egui::Event::Text(t) = e {
                    raw.extend_from_slice(t.as_bytes());
                    state.server_mode_echo.push_str(t);
                    false
                } else {
                    true
                }
            }));

            // ── Touches de navigation readline ────────────────────────────────
            if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
                // Entrée = CR, comme un vrai terminal (le tty le convertit en LF en mode
                // canonique ; les applications plein écran attendent bien CR).
                raw.push(b'\r');
                // Extraire la commande depuis current_line AVANT que le serveur
                // n'envoie \r\n (qui effacera current_line). C'est le seul moment
                // où la ligne complète (prompt + commande complétée) est visible.
                if let Some(cmd) = extract_cmd_from_line(&state.current_line).filter(|_| !state.secret_prompt()) {
                    push_session_history(&mut state.session_history, &cmd);
                    state.pending_history_save = true;
                }
                state.server_managed = false;
                state.server_mode_echo.clear();
                state.input.clear();
            }
            if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Backspace)) {
                raw.push(0x7F);
                state.server_mode_echo.pop();
            }
            if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Delete)) {
                raw.extend_from_slice(b"\x1b[3~");
                state.server_mode_echo.clear();
            }
            // Tab via tab_pressed (déjà retiré de la queue ci-dessus).
            if tab_pressed {
                raw.push(b'\t');
                // Le shell va réécrire la ligne complète → écho local invalide.
                state.server_mode_echo.clear();
            }
            // Flèches : position curseur inconnue localement après déplacement.
            if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowUp)) {
                raw.extend_from_slice(b"\x1b[A");
                state.server_mode_echo.clear();
            }
            if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowDown)) {
                raw.extend_from_slice(b"\x1b[B");
                state.server_mode_echo.clear();
            }
            if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowLeft)) {
                raw.extend_from_slice(b"\x1b[D");
                state.server_mode_echo.clear();
            }
            if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowRight)) {
                raw.extend_from_slice(b"\x1b[C");
                state.server_mode_echo.clear();
            }
            if ui.input_mut(|i| {
                i.consume_key(Modifiers::NONE, Key::Home)
                    || i.consume_key(Modifiers::CTRL, Key::A)
            }) {
                raw.push(0x01);
                state.server_mode_echo.clear();
            }
            if ui.input_mut(|i| {
                i.consume_key(Modifiers::NONE, Key::End)
                    || i.consume_key(Modifiers::CTRL, Key::E)
            }) {
                raw.push(0x05);
                state.server_mode_echo.clear();
            }
            if ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::W)) {
                raw.push(0x17);
                delete_last_word(&mut state.server_mode_echo);
            }
            if ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::U)) {
                raw.push(0x15);
                state.server_mode_echo.clear();
            }
            if ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::K)) {
                raw.push(0x0b);
                state.server_mode_echo.clear();
            }
            if ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::L)) {
                raw.push(0x0c);
                state.server_mode_echo.clear();
            }
            if ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::D)) {
                raw.push(0x04);
            }
            if ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::C)) {
                raw.push(0x03);
                state.server_managed = false;
                state.server_mode_echo.clear();
                state.input.clear();
            }
            if ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::Z)) {
                raw.push(0x1a);
            }

            if !raw.is_empty() {
                to_send = Some(raw);
            }
        } else {
            // ── Mode local (buffer côté client) ──────────────────────────────

            if ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::C)) {
                state.input.clear();
                state.show_history_dropdown = false;
                state.history_dropdown_idx = None;
                to_send = Some(vec![0x03]);
            }

            if ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::U)) {
                state.input.clear();
                state.show_history_dropdown = false;
                state.history_dropdown_idx = None;
            }

            if ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::W)) {
                delete_last_word(&mut state.input);
                state.show_history_dropdown = false;
                state.history_dropdown_idx = None;
            }

            if ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::L)) {
                to_send = Some(vec![0x0c]);
            }

            // Flèche Haut : remplace l'input par la commande précédente (plus ancienne).
            if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowUp)) {
                let hist_len = state.session_history.len();
                if hist_len > 0 {
                    let next = match state.history_nav_idx {
                        None => {
                            state.history_nav_saved = state.input.clone();
                            0
                        }
                        Some(n) => (n + 1).min(hist_len - 1),
                    };
                    state.history_nav_idx = Some(next);
                    state.input = state.session_history[next].clone();
                    state.cursor_to_end = true;
                }
                state.show_history_dropdown = false;
            }

            if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowDown)) {
                match state.history_nav_idx {
                    None => {}
                    Some(0) => {
                        state.history_nav_idx = None;
                        state.input = std::mem::take(&mut state.history_nav_saved);
                        state.cursor_to_end = true;
                    }
                    Some(n) => {
                        let prev = n - 1;
                        state.history_nav_idx = Some(prev);
                        state.input = state.session_history[prev].clone();
                        state.cursor_to_end = true;
                    }
                }
                state.show_history_dropdown = false;
            }

            // Échap : ferme le dropdown de recherche, ou efface la saisie et quitte la navigation.
            if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                if state.show_history_dropdown {
                    state.show_history_dropdown = false;
                    state.history_dropdown_idx = None;
                } else {
                    state.input.clear();
                    state.history_nav_idx = None;
                    state.history_nav_saved.clear();
                }
            }

            // Entrée avec dropdown de recherche ouvert : sélectionne sans envoyer.
            if state.show_history_dropdown
                && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter))
            {
                let hist = build_filtered_history(&state.session_history, &state.input);
                if let Some(idx) = state.history_dropdown_idx {
                    if let Some(cmd) = hist.get(idx) {
                        state.input = cmd.clone();
                    }
                }
                state.show_history_dropdown = false;
                state.history_dropdown_idx = None;
                state.history_nav_idx = None;
                state.history_nav_saved.clear();
            }

            // Tab via tab_pressed (déjà retiré de la queue ci-dessus).
            if tab_pressed {
                if state.show_history_dropdown {
                    let hist = build_filtered_history(&state.session_history, &state.input);
                    if let Some(idx) = state.history_dropdown_idx {
                        if let Some(cmd) = hist.get(idx) {
                            state.input = cmd.clone();
                        }
                    }
                    state.show_history_dropdown = false;
                    state.history_dropdown_idx = None;
                } else {
                    // Envoie le buffer local + \t au shell.
                    // readline reçoit les octets via le PTY et traite \t comme
                    // complétion en tenant compte du contexte (guillemets, pipes…).
                    let mut bytes = state.input.as_bytes().to_vec();
                    bytes.push(b'\t');
                    to_send = Some(bytes);
                    state.input.clear();
                    state.server_managed = true;
                }
            }
        }
    }

    // font_id DOIT être déclaré ici et passé à tous les widgets du terminal.
    // Ne jamais le supprimer : il contrôle la police monospace + taille de toute la zone.
    let font_id = FontId::monospace(state.font_size);

    let frame_resp = egui::Frame::new()
        .fill(bg)
        .inner_margin(egui::Margin::same(6))
        .show(ui, |ui| {
            // ── Barre de recherche historique ────────────────────────────────
            if state.show_history_search {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("(reverse-i-search):").color(Color32::YELLOW));
                    ui.text_edit_singleline(&mut state.history_search_query);
                    if ui.small_button("X").clicked() {
                        state.show_history_search = false;
                        state.history_search_query.clear();
                    }
                });
            }

            let available = ui.available_size();

            // Taille du PTY : zone visible (moins la barre de défilement) / cellule de police.
            let (cell_w, cell_h) = ui.fonts(|f| (f.glyph_width(&font_id, 'M'), f.row_height(&font_id)));
            if cell_w > 0.0 && cell_h > 0.0 {
                let cols = ((available.x - SCROLLBAR_PX) / cell_w).floor().max(20.0) as u32;
                let rows = (available.y / cell_h).floor().max(5.0) as u32;
                state.pty_size = (cols, rows);
            }

            // ── Zone de défilement : sortie du terminal ───────────────────────
            // Chaque ligne est un Label unique (LayoutJob multi-couleur) afin que
            // la sélection souris couvre toute la ligne, pas seulement un span.
            ScrollArea::vertical()
                .auto_shrink([false; 2])
                .stick_to_bottom(state.scroll_to_bottom)
                .show(ui, |ui| {
                    ui.set_min_size(available);

                    for line in &state.lines {
                        ui.horizontal_wrapped(|ui| {
                            ui.style_mut().spacing.item_spacing.x = 0.0;
                            for span in &line.spans {
                                let mut rt = egui::RichText::new(&span.text)
                                    .font(font_id.clone())
                                    .color(span.fg);
                                if span.bold { rt = rt.strong(); }
                                if let Some(bg) = span.bg { rt = rt.background_color(bg); }
                                ui.label(rt);
                            }
                            // Ligne vide → espace pour maintenir la hauteur de ligne.
                            if line.spans.is_empty() {
                                ui.label(egui::RichText::new(" ").font(font_id.clone()));
                            }
                        });
                    }

                    // Affiche la ligne en cours (SSH) + local echo (saisie utilisateur).
                    ui.horizontal_wrapped(|ui| {
                        ui.style_mut().spacing.item_spacing.x = 0.0;
                        for span in &state.current_line {
                            let mut rt = egui::RichText::new(&span.text)
                                .font(font_id.clone())
                                .color(span.fg);
                            if span.bold { rt = rt.strong(); }
                            if let Some(bg) = span.bg { rt = rt.background_color(bg); }
                            ui.label(rt);
                        }
                        // Local echo : en mode piloté par le serveur on affiche les
                        // caractères tapés depuis la dernière réponse serveur (écho
                        // immédiat, effacé dès que le serveur confirme via feed()).
                        if state.server_managed {
                            ui.label(
                                egui::RichText::new(format!("{}█", state.server_mode_echo))
                                    .font(font_id.clone())
                                    .color(Color32::WHITE),
                            );
                        } else {
                            let masked = state.secret_prompt();
                            let chars: Vec<char> = state.input.chars().map(|c| if masked { '•' } else { c }).collect();
                            let pos = state.cursor_char_pos.min(chars.len());
                            let before: String = chars[..pos].iter().collect();
                            let after: String = chars[pos..].iter().collect();
                            if !before.is_empty() {
                                ui.label(
                                    egui::RichText::new(before)
                                        .font(font_id.clone())
                                        .color(Color32::WHITE),
                                );
                            }
                            ui.label(
                                egui::RichText::new("█")
                                    .font(font_id.clone())
                                    .color(Color32::WHITE),
                            );
                            if !after.is_empty() {
                                ui.label(
                                    egui::RichText::new(after)
                                        .font(font_id.clone())
                                        .color(Color32::from_rgb(180, 180, 180)),
                                );
                            }
                        }
                    });
                });

            // ── Liste déroulante de l'historique ─────────────────────────────
            if state.show_history_dropdown {
                let hist = build_filtered_history(&state.session_history, &state.input);

                // Referme si le filtre n'a plus de résultats.
                if hist.is_empty() {
                    state.show_history_dropdown = false;
                    state.history_dropdown_idx = None;
                } else {
                    // Corrige l'index si le filtre a réduit la liste.
                    if let Some(idx) = state.history_dropdown_idx {
                        if idx >= hist.len() {
                            state.history_dropdown_idx = Some(0);
                        }
                    }

                    let clip = ui.clip_rect();
                    let item_h = state.font_size + 10.0;
                    let visible_count = hist.len().min(8) as f32;
                    let dropdown_h = visible_count * item_h + 10.0;
                    let dropdown_w = (clip.width() - 24.0).clamp(200.0, 640.0);

                    // Positionne la liste juste au-dessus de la ligne d'écho.
                    let pos = egui::pos2(
                        clip.left() + 12.0,
                        clip.bottom() - dropdown_h - item_h * 1.8,
                    );

                    let selected_idx = state.history_dropdown_idx;
                    let mut new_input: Option<String> = None;
                    let mut close_dropdown = false;

                    egui::Area::new(egui::Id::new("hist_dropdown"))
                        .order(egui::Order::Foreground)
                        .fixed_pos(pos)
                        .show(ui.ctx(), |ui| {
                            ui.set_max_width(dropdown_w);
                            egui::Frame::new()
                                .fill(Color32::from_rgb(28, 28, 45))
                                .stroke(egui::Stroke::new(
                                    1.0,
                                    Color32::from_rgb(90, 90, 170),
                                ))
                                .inner_margin(egui::Margin::same(4))
                                .show(ui, |ui| {
                                    // En-tête discret.
                                    ui.label(
                                        egui::RichText::new(Lang::fmt(&lang.term_history, &[
                                            ("i", &selected_idx.map(|i| i + 1).unwrap_or(0).to_string()),
                                            ("n", &hist.len().to_string()),
                                        ]))
                                        .small()
                                        .color(Color32::from_rgb(120, 120, 180)),
                                    );
                                    ui.separator();

                                    egui::ScrollArea::vertical()
                                        .max_height(dropdown_h - 32.0)
                                        .show(ui, |ui| {
                                            // Affiche du plus ancien (haut) au plus récent (bas).
                                            let len = hist.len();
                                            for rev_i in 0..len {
                                                let i = len - 1 - rev_i;
                                                let entry = &hist[i];
                                                let selected = selected_idx == Some(i);

                                                let resp = ui.selectable_label(
                                                    selected,
                                                    egui::RichText::new(entry.as_str())
                                                        .font(FontId::monospace(
                                                            state.font_size - 1.0,
                                                        ))
                                                        .color(if selected {
                                                            Color32::WHITE
                                                        } else {
                                                            Color32::from_rgb(200, 200, 220)
                                                        }),
                                                );

                                                // Fait défiler pour garder la sélection visible.
                                                if selected {
                                                    resp.scroll_to_me(Some(egui::Align::Center));
                                                }

                                                // Clic souris → sélectionne.
                                                if resp.clicked() {
                                                    new_input = Some(entry.clone());
                                                    close_dropdown = true;
                                                }
                                            }
                                        });
                                });
                        });

                    if let Some(cmd) = new_input {
                        state.input = cmd;
                    }
                    if close_dropdown {
                        state.show_history_dropdown = false;
                        state.history_dropdown_idx = None;
                    }
                }
            }

            // ── Champ de saisie invisible (capture clavier uniquement) ────────
            let input_before = state.input.clone();
            let response = ui.add_sized(
                [0.0, 0.0],
                egui::TextEdit::singleline(&mut state.input)
                    .font(egui::TextStyle::Monospace)
                    .frame(false)
                    .text_color(Color32::TRANSPARENT),
            );

            // Repositionne le curseur interne du TextEdit en fin de texte
            // après toute modification programmatique (sélection depuis l'historique).
            if state.cursor_to_end {
                state.cursor_to_end = false;
                let char_count = state.input.chars().count();
                let mut te_state = egui::TextEdit::load_state(ui.ctx(), response.id)
                    .unwrap_or_default();
                te_state.cursor.set_char_range(Some(egui::text::CCursorRange::one(
                    egui::text::CCursor::new(char_count),
                )));
                egui::TextEdit::store_state(ui.ctx(), response.id, te_state);
                state.cursor_char_pos = char_count;
            }

            // Lit la position réelle du curseur TextEdit pour synchroniser l'affichage.
            if let Some(te_state) = egui::TextEdit::load_state(ui.ctx(), response.id) {
                if let Some(range) = te_state.cursor.char_range() {
                    state.cursor_char_pos = range.primary.index;
                }
            }
            // Gestion du focus :
            // - En mode server_managed : on force toujours le focus sur le terminal.
            //   egui peut avoir déplacé le focus suite au Tab (traversée de focus GUI) ;
            //   on le récupère immédiatement pour que les touches suivantes soient capturées.
            // - En mode local : on ne vole le focus que si aucun autre widget ne l'a
            //   (pour ne pas interrompre les champs de formulaire, l'explorateur, etc.).
            if !modal_open {
                if state.server_managed {
                    response.request_focus();
                } else {
                    let another_widget_has_focus = ui.ctx().memory(|m| {
                        m.focused().is_some_and(|id| id != response.id)
                    });
                    if !another_widget_has_focus && !response.has_focus() {
                        response.request_focus();
                    }
                }
            }
            // En mode server_managed, input_focused est forcé à true même si egui
            // a momentanément déplacé le focus, pour que terminal_active reste vrai.
            state.input_focused = response.has_focus() || state.server_managed;

            // Si l'utilisateur a tapé un caractère pendant la navigation historique,
            // on quitte la navigation (son texte modifié devient la saisie courante).
            if state.history_nav_idx.is_some() && state.input != input_before {
                state.history_nav_idx = None;
                state.history_nav_saved.clear();
            }

            // Entrée validée → envoie la ligne au serveur (avec \n) et vide le champ.
            // (Cas dropdown déjà traité avant le Frame par consume_key.)
            if response.has_focus()
                && ui.input(|i| i.key_pressed(Key::Enter))
                && !state.show_history_dropdown
            {
                let cmd = state.input.clone();
                // Une saisie à l'invite de mot de passe ne doit jamais entrer dans l'historique
                // (il est sauvegardé chiffré dans le coffre).
                if !state.secret_prompt() && push_session_history(&mut state.session_history, &cmd) {
                    state.pending_history_save = true;
                }
                let mut send_cmd = cmd;
                send_cmd.push('\r');
                to_send = Some(send_cmd.into_bytes());
                state.input.clear();
                state.history_nav_idx = None;
                state.history_nav_saved.clear();
            }
        });

    // ── Ctrl+C : copie ou SIGINT ──────────────────────────────────────────────
    // Vérifié APRÈS le rendu des labels pour laisser egui traiter la copie en premier.
    // Si egui a copié du texte cette frame (via la sélection label), on mémorise le
    // texte et on n'envoie PAS SIGINT. Sinon, on envoie SIGINT normalement.
    // egui 0.31 : une copie est une commande de sortie (OutputCommand::CopyText).
    let just_copied = ui.ctx().output(|o| {
        o.commands.iter().find_map(|c| match c {
            egui::OutputCommand::CopyText(t) => Some(t.clone()),
            _ => None,
        })
    }).unwrap_or_default();
    if !just_copied.is_empty() {
        state.selected_text = just_copied.clone();
    }
    if to_send.is_none() && terminal_focused {
        if ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::C)) {
            if just_copied.is_empty() {
                // Rien n'a été sélectionné/copié → interrompre le processus.
                state.input.clear();
                to_send = Some(vec![0x03]);
            }
            // Sinon : la copie a déjà été gérée par le label, rien à faire.
        }
    }

    // ── Menu contextuel clic droit ────────────────────────────────────────────
    // Variables d'action : remplies dans la closure, appliquées après.
    let mut do_copy  = false;
    let mut do_paste = false;
    let selected_snapshot  = state.selected_text.clone();
    let clipboard_snapshot = state.clipboard_mirror.clone();

    frame_resp.response.context_menu(|ui| {
        // "Copier" : visible si du texte a déjà été sélectionné.
        if !selected_snapshot.is_empty() {
            if ui.button(&lang.term_copy).clicked() {
                do_copy = true;
                ui.close_menu();
            }
        } else {
            ui.add_enabled(false, egui::Button::new(&lang.term_copy))
                .on_disabled_hover_text(&lang.term_copy_hint);
        }

        ui.separator();

        // "Coller" : visible si le presse-papiers contient du texte.
        if !clipboard_snapshot.is_empty() {
            let preview: String = clipboard_snapshot.chars().take(40).collect();
            let label = if clipboard_snapshot.len() > 40 {
                format!("{}  « {}… »", lang.term_paste, preview)
            } else {
                format!("{}  « {} »", lang.term_paste, preview)
            };
            if ui.button(label).clicked() {
                do_paste = true;
                ui.close_menu();
            }
        } else {
            ui.add_enabled(false, egui::Button::new(&lang.term_paste))
                .on_disabled_hover_text(&lang.term_clipboard_empty);
        }
    });

    // Application des actions hors closure (pour éviter les conflits de borrow sur state).
    if do_copy {
        ui.ctx().copy_text(state.selected_text.clone());
    }
    if do_paste {
        state.input.push_str(&state.clipboard_mirror);
    }

    // ── Popup de confirmation de transfert de fichier ─────────────────────────
    if let Some(pending) = &mut state.dropped_file {
        let mut confirmed = false;
        let mut cancelled = false;

        egui::Window::new(&lang.term_upload_title)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ui.ctx(), |ui| {
                egui::Grid::new("upload_grid")
                    .num_columns(2)
                    .spacing([8.0, 6.0])
                    .show(ui, |ui| {
                        ui.strong(&lang.term_upload_file);
                        ui.label(&pending.filename);
                        ui.end_row();

                        ui.strong(&lang.term_upload_size);
                        ui.label(lang.format_size(pending.content.len() as u64));
                        ui.end_row();

                        ui.strong(&lang.term_upload_dest);
                        ui.text_edit_singleline(&mut pending.remote_path);
                        ui.end_row();
                    });

                ui.add_space(8.0);
                ui.separator();
                ui.add_space(4.0);

                ui.horizontal(|ui| {
                    if ui.button(&lang.term_upload_btn).clicked() { confirmed = true; }
                    if ui.button(&lang.dlg_cancel_btn).clicked() { cancelled = true; }
                });
            });

        if confirmed {
            state.upload_confirmed = state.dropped_file.take();
        } else if cancelled {
            state.dropped_file = None;
        }
    }

    to_send
}

// ─── Utilitaires ──────────────────────────────────────────────────────────────

/// Convertit une TermLine (multi-spans colorés) en LayoutJob egui.
/// Un seul widget Label par ligne → sélection souris couvre toute la ligne.
fn line_to_job(line: &TermLine, font_id: &FontId) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    for span in &line.spans {
        let mut fmt = egui::TextFormat {
            font_id: font_id.clone(),
            color: span.fg,
            ..Default::default()
        };
        if span.bold {
            fmt.color = span.fg; // conserver la couleur même en gras
        }
        job.append(&span.text, 0.0, fmt);
    }
    job
}



#[cfg(test)]
mod tests {
    use super::*;

    fn text(t: &TerminalState) -> String {
        t.current_line.iter().map(|s| s.text.as_str()).collect()
    }

    #[test]
    fn csi_with_tilde_does_not_swallow_following_text() {
        let mut t = TerminalState::new();
        t.feed(b"a\x1b[3~bc");
        assert_eq!(text(&t), "abc");
    }

    #[test]
    fn erase_to_end_keeps_the_prompt_but_full_erase_clears() {
        let mut t = TerminalState::new();
        t.feed(b"user@host:~$ \x1b[K");
        assert_eq!(text(&t), "user@host:~$ ");
        t.feed(b"\x1b[2K");
        assert_eq!(text(&t), "");
    }

    #[test]
    fn tab_advances_to_next_multiple_of_eight() {
        let mut t = TerminalState::new();
        t.feed(b"abc\tx");
        assert_eq!(text(&t), "abc     x");
    }

    #[test]
    fn extended_colors_are_parsed() {
        let mut t = TerminalState::new();
        t.feed(b"\x1b[38;5;196;48;2;1;2;3mX");
        let span = &t.current_line[0];
        assert_eq!(span.fg, palette_256(196));
        assert_eq!(span.bg, Some(Color32::from_rgb(1, 2, 3)));
    }

    #[test]
    fn password_prompt_is_detected() {
        let mut t = TerminalState::new();
        t.feed(b"[sudo] password for bob: ");
        assert!(t.secret_prompt());
        t.feed(b"\r\nbob@host:~$ ");
        assert!(!t.secret_prompt());
    }
}
