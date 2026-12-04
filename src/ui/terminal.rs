/// Widget terminal : émulateur à grille (crate `vt100`) + rendu egui.
///
/// Le serveur gère tout (écho, édition de ligne, plein écran) : chaque touche part
/// immédiatement sur le canal SSH (voir `keys`), la sortie est interprétée par `vt100`
/// (grille, curseur, écran alternatif pour vim/nano/htop/less, régions de défilement,
/// historique de défilement, couleurs 256 / vraies couleurs, caractères larges).
/// L'ancien historique de commandes reste disponible comme aide non intrusive
/// (Ctrl+Maj+R ; Ctrl+R reste la recherche du shell) qui insère du texte dans le terminal.
use crate::i18n::Lang;
use crate::ui::keys;
use egui::{Align2, Color32, FontId, Key, Pos2, Rect, Sense, Ui, Vec2};
use std::collections::VecDeque;

// ─── Constantes ───────────────────────────────────────────────────────────────

/// Lignes d'historique de défilement conservées par onglet.
const SCROLLBACK_LINES: usize = 10_000;

/// Nombre maximal de commandes dans l'historique de session (par onglet).
const MAX_SESSION_HISTORY: usize = 50;

/// Taille du PTY avant que le widget ait été mesuré (colonnes, lignes).
pub const DEFAULT_PTY_SIZE: (u32, u32) = (80, 24);

/// Marge intérieure du terminal (px).
const PADDING: f32 = 6.0;

/// Lignes défilées par cran de molette.
const WHEEL_LINES: usize = 3;

const DEFAULT_FG: Color32 = Color32::from_rgb(204, 204, 204);
const DEFAULT_BG: Color32 = Color32::from_rgb(20, 20, 30);
const SELECTION_BG: Color32 = Color32::from_rgb(60, 90, 160);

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

/// Mots qui signalent une invite de secret (minuscules, langues de l'application).
const SECRET_WORDS: &[&str] = &["password", "passphrase", "mot de passe", "passwort", "passwd", "parola d'ordine"];

// ─── Transfert de fichier par glisser-déposer ─────────────────────────────────

#[derive(Clone)]
pub struct PendingUpload {
    pub filename: String,
    pub content: Vec<u8>,
    pub remote_path: String,
}

// ─── État du terminal ─────────────────────────────────────────────────────────

pub struct TerminalState {
    /// Émulateur : grille, curseur, modes, historique de défilement.
    parser: vt100::Parser,
    pub font_size: f32,
    /// Taille (colonnes, lignes) déduite de la zone visible et de la police.
    pub pty_size: (u32, u32),
    /// Dernière taille communiquée au serveur (PTY ou `window-change`).
    pub sent_size: (u32, u32),
    /// Sélection souris : points de départ et d'arrivée (voir `TextPoint`), attachés au
    /// texte et non à l'écran : elle suit le texte quand on fait défiler l'historique.
    selection: Option<(TextPoint, TextPoint)>,
    /// Dernier texte sélectionné (menu contextuel « Copier »).
    pub selected_text: String,
    /// Fichier glissé-déposé en attente de confirmation.
    pub dropped_file: Option<PendingUpload>,
    /// Upload confirmé, prêt à être envoyé par l'appelant.
    pub upload_confirmed: Option<PendingUpload>,

    /// Historique de session (max 50 commandes). Index 0 = la plus récente.
    pub session_history: VecDeque<String>,
    /// Levé quand une commande est ajoutée à l'historique (sauvegarde chiffrée par l'app).
    pub pending_history_save: bool,
    /// Texte tapé depuis le dernier retour chariot (sert uniquement à alimenter l'historique).
    typed: String,
    show_history: bool,
    history_filter: String,
    history_focus_pending: bool,
}

impl TerminalState {
    pub fn new() -> Self {
        let (cols, rows) = DEFAULT_PTY_SIZE;
        Self {
            parser: vt100::Parser::new(rows as u16, cols as u16, SCROLLBACK_LINES),
            font_size: 13.0,
            pty_size: DEFAULT_PTY_SIZE,
            sent_size: DEFAULT_PTY_SIZE,
            selection: None,
            selected_text: String::new(),
            dropped_file: None,
            upload_confirmed: None,
            session_history: VecDeque::new(),
            pending_history_save: false,
            typed: String::new(),
            show_history: false,
            history_filter: String::new(),
            history_focus_pending: false,
        }
    }

    /// Données reçues du serveur : interprétées par l'émulateur.
    pub fn feed(&mut self, data: &[u8]) {
        self.parser.process(data);
    }

    /// Message d'état de l'application (connexion, fin de session) affiché sur sa propre
    /// ligne. Quitte d'abord l'écran alternatif et rétablit le curseur : après une coupure
    /// en plein vim, le message doit rester lisible.
    pub fn status_line(&mut self, color: u8, msg: &str) {
        self.parser.process(format!("\x1b[?1049l\x1b[?25h\x1b[0m\r\n\x1b[{color}m{msg}\x1b[0m\r\n").as_bytes());
    }

    /// Grille courante (tests et rendu).
    pub fn screen(&self) -> &vt100::Screen {
        self.parser.screen()
    }

    /// Adapte la grille à la taille du widget.
    fn resize(&mut self, cols: u32, rows: u32) {
        if (cols, rows) != self.pty_size {
            self.pty_size = (cols, rows);
            self.parser.screen_mut().set_size(rows as u16, cols as u16);
            self.selection = None;
        }
    }

    /// Dossier courant du shell, lu dans l'invite sous le curseur (voir `prompt_dir`).
    /// `None` en plein écran (éditeur) ou si l'invite n'a pas une forme reconnue.
    pub fn current_dir(&self) -> Option<String> {
        let screen = self.parser.screen();
        if screen.alternate_screen() {
            return None;
        }
        let (row, col) = screen.cursor_position();
        prompt_dir(&screen.contents_between(row, 0, row, col))
    }

    /// true si le curseur est sur une invite de mot de passe (sudo, su, phrase secrète…) :
    /// ce qui est tapé ne doit pas entrer dans l'historique.
    pub fn secret_prompt(&self) -> bool {
        let screen = self.parser.screen();
        let (row, col) = screen.cursor_position();
        let line = screen.contents_between(row, 0, row, col).to_lowercase();
        let line = line.trim_end();
        line.ends_with(':') && SECRET_WORDS.iter().any(|w| line.contains(w))
    }

    /// Octets d'un collage : à une invite de mot de passe, texte brut sans saut de ligne final
    /// (voir `keys::secret_paste_bytes`) ; ailleurs, avec le mode « bracketed paste » si
    /// l'application l'a demandé.
    fn paste_payload(&self, text: &str) -> Vec<u8> {
        if self.secret_prompt() {
            keys::secret_paste_bytes(text)
        } else {
            keys::paste_bytes(text, self.parser.screen().bracketed_paste())
        }
    }

    /// Suit ce que l'utilisateur tape pour alimenter l'historique des commandes.
    /// Ignoré en plein écran (éditeur) et à une invite de secret.
    fn track_typing(&mut self, bytes: &[u8], is_enter: bool) {
        if self.parser.screen().alternate_screen() || self.secret_prompt() {
            self.typed.clear();
            return;
        }
        if is_enter {
            let cmd = self.typed.trim().to_string();
            self.typed.clear();
            if push_session_history(&mut self.session_history, &cmd) {
                self.pending_history_save = true;
            }
        } else if bytes == [0x7f] {
            self.typed.pop();
        } else if bytes.first().is_some_and(|b| *b < 0x20 || *b == 0x1b) {
            // Ctrl+C, flèches, Tab… : la ligne a changé de façon imprévisible.
            self.typed.clear();
        } else if let Ok(s) = std::str::from_utf8(bytes) {
            self.typed.push_str(s);
        }
    }

    /// Point de texte sous une ligne d'écran : la ligne devient une ligne de texte
    /// (indépendante du défilement), la colonne reste une frontière entre caractères.
    fn text_point(&self, screen_row: u16, boundary: u16) -> TextPoint {
        TextPoint { line: screen_row as i64 - self.parser.screen().scrollback() as i64, col: boundary }
    }

    /// Ligne d'écran où se trouve une ligne de texte avec le défilement actuel, si elle est visible.
    fn screen_row(&self, line: i64) -> Option<u16> {
        let screen = self.parser.screen();
        let row = line + screen.scrollback() as i64;
        (0..screen.size().0 as i64).contains(&row).then_some(row as u16)
    }

    /// Texte sélectionné (vide si aucune sélection), même pour les lignes sorties de l'écran
    /// depuis : l'historique est parcouru puis le défilement remis tel quel. Une ligne coupée
    /// par le retour automatique n'est pas séparée par un saut de ligne.
    fn selection_text(&mut self) -> String {
        let Some((a, b)) = self.selection else { return String::new() };
        let (start, end) = if a <= b { (a, b) } else { (b, a) };
        let saved = self.parser.screen().scrollback();
        let cols = self.parser.screen().size().1;
        let mut out = String::new();
        let last = end.line.min(start.line + MAX_SELECTION_LINES);
        for line in start.line..=last {
            // Amène la ligne à l'écran (ligne du haut pour l'historique).
            self.parser.screen_mut().set_scrollback((-line).max(0) as usize);
            let Some(row) = self.screen_row(line) else { continue };
            let from = if line == start.line { start.col } else { 0 };
            let to = if line == end.line { end.col } else { cols };
            let screen = self.parser.screen();
            let text = if to > from { screen.contents_between(row, from, row, to) } else { String::new() };
            let wrapped = line != end.line && screen.row_wrapped(row);
            if wrapped {
                out.push_str(&text);
            } else {
                out.push_str(text.trim_end());
                if line != last {
                    out.push('\n');
                }
            }
        }
        self.parser.screen_mut().set_scrollback(saved);
        out.trim_end().to_string()
    }

    /// Sélectionne la ligne entière sous `screen_row` (avec ses suites si elle a été coupée
    /// par le retour automatique) et renvoie son texte.
    fn select_line(&mut self, screen_row: u16) -> String {
        let screen = self.parser.screen();
        let (rows, cols) = screen.size();
        let mut first = screen_row;
        while first > 0 && screen.row_wrapped(first - 1) {
            first -= 1;
        }
        let mut last = screen_row;
        while last + 1 < rows && screen.row_wrapped(last) {
            last += 1;
        }
        self.selection = Some((self.text_point(first, 0), self.text_point(last, cols)));
        self.selection_text()
    }
}

/// Point d'une sélection : ligne de texte (0 = haut de l'écran sans défilement, négatif dans
/// l'historique) et frontière de colonne (avant le caractère de ce numéro). La sélection
/// couvre les caractères entre les deux frontières.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct TextPoint {
    line: i64,
    col: u16,
}

/// Lignes copiées au plus en une sélection (un glissé sur tout l'historique reste borné).
const MAX_SELECTION_LINES: i64 = 5000;

// ─── Historique des commandes ─────────────────────────────────────────────────

/// Ajoute une commande en tête (sans doublon consécutif). Retourne true si ajoutée.
fn push_session_history(history: &mut VecDeque<String>, cmd: &str) -> bool {
    let cmd = cmd.trim();
    if cmd.is_empty() || history.front().is_some_and(|c| c == cmd) {
        return false;
    }
    history.push_front(cmd.to_string());
    history.truncate(MAX_SESSION_HISTORY);
    true
}

/// Commandes de l'historique contenant `filter` (insensible à la casse), récentes d'abord.
fn filter_history(history: &VecDeque<String>, filter: &str) -> Vec<String> {
    let f = filter.trim().to_lowercase();
    history.iter().filter(|c| f.is_empty() || c.to_lowercase().contains(&f)).cloned().collect()
}

// ─── Couleurs ─────────────────────────────────────────────────────────────────

/// Couleur ANSI standard (0..=7), normale ou vive.
fn ansi_color(n: u8, bright: bool) -> Color32 {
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
        0..=7 => ansi_color(i, false),
        8..=15 => ansi_color(i - 8, true),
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

/// Couleur vt100 -> egui ; `default` pour la couleur par défaut du terminal.
fn color(c: vt100::Color, default: Color32) -> Color32 {
    match c {
        vt100::Color::Default => default,
        vt100::Color::Idx(i) => palette_256(i),
        vt100::Color::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
    }
}

/// Attributs d'affichage résolus d'une cellule (inverse appliqué, gras = couleur vive).
#[derive(Clone, Copy, PartialEq)]
struct Look {
    fg: Color32,
    bg: Color32,
    bold: bool,
    underline: bool,
}

fn look_of(cell: &vt100::Cell, selected: bool) -> Look {
    let mut fg_raw = cell.fgcolor();
    // Gras sur une des 8 couleurs de base : version vive (comme xterm).
    if cell.bold() {
        if let vt100::Color::Idx(i @ 0..=7) = fg_raw {
            fg_raw = vt100::Color::Idx(i + 8);
        }
    }
    let (mut fg, mut bg) = (color(fg_raw, DEFAULT_FG), color(cell.bgcolor(), DEFAULT_BG));
    if cell.inverse() {
        std::mem::swap(&mut fg, &mut bg);
    }
    if selected {
        bg = SELECTION_BG;
    }
    Look { fg, bg, bold: cell.bold(), underline: cell.underline() }
}

// ─── Rendu et saisie ──────────────────────────────────────────────────────────

/// Affiche le terminal, traite la saisie et retourne les octets à envoyer au serveur.
pub fn render(state: &mut TerminalState, ui: &mut Ui, modal_open: bool, lang: &Lang) -> Option<Vec<u8>> {
    let mut to_send: Vec<u8> = Vec::new();

    // Ctrl+molette : zoom de la police.
    let (scroll_y, ctrl_held) = ui.input(|i| (i.smooth_scroll_delta.y, i.modifiers.ctrl));
    if ctrl_held && scroll_y != 0.0 && ui.rect_contains_pointer(ui.available_rect_before_wrap()) {
        state.font_size = (state.font_size + scroll_y * 0.05).clamp(8.0, 32.0);
    }

    // Zone occupée par le terminal et sa grille.
    let font = FontId::monospace(state.font_size);
    let (cell_w, cell_h) = ui.fonts(|f| (f.glyph_width(&font, 'M'), f.row_height(&font)));
    // Seule la partie visible compte : si un panneau voisin déborde, la zone disponible
    // peut dépasser le bas de la fenêtre et les dernières lignes seraient coupées.
    let visible = ui.available_rect_before_wrap().intersect(ui.clip_rect());
    let (rect, resp) = ui.allocate_exact_size(visible.size().max(Vec2::splat(1.0)), Sense::click_and_drag());
    let origin = rect.min + Vec2::splat(PADDING);
    if cell_w > 0.0 && cell_h > 0.0 {
        let cols = ((rect.width() - 2.0 * PADDING) / cell_w).floor().max(2.0) as u32;
        let rows = ((rect.height() - 2.0 * PADDING) / cell_h).floor().max(2.0) as u32;
        state.resize(cols, rows);
    }

    // ── Focus : le terminal le garde, sauf si une fenêtre modale ou un autre champ l'a ──
    if !modal_open && !state.show_history {
        let other_focused = ui.memory(|m| m.focused().is_some_and(|id| id != resp.id));
        if resp.clicked() || resp.drag_started() || !other_focused {
            resp.request_focus();
        } else {
            // Un autre champ a le focus (nom de dossier, renommage, mot de passe…). S'il
            // disparaît, egui ne le libère qu'à l'image suivante : sans redessin, cette image
            // n'arriverait qu'à la prochaine touche, que le terminal perdrait. Un redessin
            // léger rend le clavier au terminal dès que le champ n'est plus affiché.
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        }
    }
    let focused = resp.has_focus() && !modal_open && !state.show_history;
    if focused {
        // Tab, flèches et Échap doivent aller au serveur, pas déplacer le focus d'egui.
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(
                resp.id,
                egui::EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true },
            )
        });
    }

    // ── Souris : sélection et molette ─────────────────────────────────────────
    // Ligne sous le pointeur, et frontière de colonne la plus proche : un clic sur la moitié
    // gauche d'un caractère commence avant lui, sur la moitié droite après lui.
    let size = state.pty_size;
    let row_at = |pos: Pos2| ((pos.y - origin.y) / cell_h).floor().clamp(0.0, (size.1 - 1) as f32) as u16;
    let boundary_at = |pos: Pos2| ((pos.x - origin.x) / cell_w).round().clamp(0.0, size.0 as f32) as u16;
    if resp.drag_started() {
        // Point de départ : là où le bouton a été enfoncé, pas là où le glissé est reconnu
        // (quelques pixels plus loin, ce qui décalait le début d'un caractère).
        let press = ui.input(|i| i.pointer.press_origin()).or(resp.interact_pointer_pos());
        if let Some(p) = press {
            let start = state.text_point(row_at(p), boundary_at(p));
            state.selection = Some((start, start));
            state.selected_text.clear();
        }
    }
    if resp.dragged() {
        if let (Some(pos), Some((start, _))) = (resp.interact_pointer_pos(), state.selection) {
            // Glissé au-delà du haut ou du bas : l'historique défile et la sélection s'étend.
            if !state.parser.screen().alternate_screen() {
                let cur = state.parser.screen().scrollback();
                if pos.y < rect.top() + PADDING {
                    state.parser.screen_mut().set_scrollback(cur + 1);
                    ui.ctx().request_repaint();
                } else if pos.y > rect.bottom() - PADDING && cur > 0 {
                    state.parser.screen_mut().set_scrollback(cur - 1);
                    ui.ctx().request_repaint();
                }
            }
            state.selection = Some((start, state.text_point(row_at(pos), boundary_at(pos))));
        }
    }
    if resp.clicked() {
        state.selection = None;
    }
    if resp.double_clicked() {
        // Double-clic : toute la ligne est sélectionnée et copiée.
        if let Some(pos) = resp.interact_pointer_pos() {
            let text = state.select_line(row_at(pos));
            if !text.is_empty() {
                ui.ctx().copy_text(text.clone());
                state.selected_text = text;
            }
        }
    }
    if resp.drag_stopped() {
        let text = state.selection_text();
        if !text.is_empty() {
            state.selected_text = text;
        }
    }
    if resp.hovered() && !ctrl_held && scroll_y != 0.0 {
        let notches = (scroll_y / 20.0).round() as i32;
        let notches = if notches == 0 { scroll_y.signum() as i32 } else { notches.clamp(-20, 20) };
        if state.parser.screen().alternate_screen() {
            // Pas d'historique en plein écran : la molette devient flèches haut/bas (less, man…).
            let app = state.parser.screen().application_cursor();
            let up = notches > 0;
            let seq: &[u8] = match (up, app) {
                (true, true) => b"\x1bOA",
                (true, false) => b"\x1b[A",
                (false, true) => b"\x1bOB",
                (false, false) => b"\x1b[B",
            };
            for _ in 0..(notches.unsigned_abs() as usize * WHEEL_LINES) {
                to_send.extend_from_slice(seq);
            }
        } else {
            let cur = state.parser.screen().scrollback() as i32;
            let next = (cur + notches * WHEEL_LINES as i32).max(0) as usize;
            state.parser.screen_mut().set_scrollback(next);
        }
    }

    // ── Clavier ───────────────────────────────────────────────────────────────
    let mut do_copy = false;
    let mut do_paste = false;
    if focused {
        let events = ui.input(|i| i.events.clone());
        let app_cursor = state.parser.screen().application_cursor();
        for ev in events {
            match ev {
                egui::Event::Text(t) => {
                    let m = ui.input(|i| i.modifiers);
                    if let Some(b) = keys::text_bytes(&t, m) {
                        state.track_typing(&b, false);
                        to_send.extend(b);
                    }
                }
                egui::Event::Key { key, pressed: true, modifiers: m, .. } => {
                    let ctrl_only = m.ctrl && !m.shift && !m.alt;
                    let ctrl_shift = m.ctrl && m.shift && !m.alt;
                    if ctrl_shift && key == Key::C {
                        do_copy = true;
                    } else if (ctrl_shift && key == Key::V) || (m.shift && !m.ctrl && key == Key::Insert) {
                        do_paste = true;
                    } else if ctrl_only && key == Key::C && state.selection.is_some() {
                        // Confort Windows : Ctrl+C copie quand du texte est sélectionné,
                        // sinon il interrompt le processus (^C).
                        do_copy = true;
                    } else if ctrl_shift && key == Key::R {
                        // Historique local : Ctrl+Maj+R, Ctrl+R reste la recherche du shell.
                        state.show_history = true;
                        state.history_focus_pending = true;
                        state.history_filter.clear();
                    } else if let Some(b) = keys::key_bytes(key, m, app_cursor) {
                        state.track_typing(&b, key == Key::Enter);
                        to_send.extend(b);
                    }
                }
                // egui transforme Ctrl+C / Ctrl+X / Ctrl+V (et Ctrl+Inser, Maj+Suppr, Maj+Inser)
                // en Copier / Couper / Coller sans envoyer la touche : on les rend à la console.
                egui::Event::Copy => {
                    let m = ui.input(|i| i.modifiers);
                    if state.selection.is_some() || m.shift {
                        do_copy = true;
                    } else if m.ctrl {
                        to_send.push(0x03); // ^C : interrompre
                    }
                }
                egui::Event::Cut => {
                    let m = ui.input(|i| i.modifiers);
                    if m.ctrl && !m.shift {
                        to_send.push(0x18); // ^X (nano : quitter)
                    } else if let Some(b) = keys::key_bytes(Key::Delete, m, app_cursor) {
                        to_send.extend(b); // Maj+Suppr
                    }
                }
                egui::Event::Paste(text) => {
                    let m = ui.input(|i| i.modifiers);
                    if m.ctrl && !m.shift && !state.secret_prompt() {
                        to_send.push(0x16); // ^V : commande de la console (nano : page suivante)
                    } else {
                        // Ctrl+Maj+V, Maj+Inser, et Ctrl+V à une invite de mot de passe (le
                        // geste le plus naturel pour coller un mot de passe) : presse-papiers.
                        to_send.extend(state.paste_payload(&text));
                        state.typed.clear();
                    }
                }
                _ => {}
            }
        }
    }
    if do_copy {
        // Texte relevé à la fin du glissé (lignes parties de l'écran comprises), sinon recalculé.
        let text = if state.selection.is_some() && !state.selected_text.is_empty() { state.selected_text.clone() } else { state.selection_text() };
        let text = if text.is_empty() { state.selected_text.clone() } else { text };
        if !text.is_empty() {
            ui.ctx().copy_text(text);
        }
        state.selection = None;
    }
    if do_paste {
        paste_clipboard(state, &mut to_send);
    }

    // ── Rendu de la grille ────────────────────────────────────────────────────
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, DEFAULT_BG);
    let screen = state.parser.screen();
    let (rows, cols) = screen.size();
    // Sélection ramenée aux lignes d'écran du défilement actuel (elle suit le texte).
    let scroll = screen.scrollback() as i64;
    let sel = state.selection.map(|(a, b)| if a <= b { (a, b) } else { (b, a) });
    let is_selected = |r: u16, c: u16| {
        sel.is_some_and(|(s, e)| {
            let line = r as i64 - scroll;
            let after_start = line > s.line || (line == s.line && c >= s.col);
            let before_end = line < e.line || (line == e.line && c < e.col);
            after_start && before_end
        })
    };

    for r in 0..rows {
        let y = origin.y + r as f32 * cell_h;
        let mut c = 0;
        while c < cols {
            let Some(cell) = screen.cell(r, c) else { break };
            if cell.is_wide_continuation() {
                c += 1;
                continue;
            }
            let look = look_of(cell, is_selected(r, c));
            // Fond : regroupé en bandes de même couleur (un seul rectangle par bande).
            let mut end = c + 1;
            while end < cols {
                let Some(cl) = screen.cell(r, end) else { break };
                if !cl.is_wide_continuation() && look_of(cl, is_selected(r, end)).bg != look.bg {
                    break;
                }
                end += 1;
            }
            let x0 = origin.x + c as f32 * cell_w;
            let run = Rect::from_min_size(Pos2::new(x0, y), Vec2::new((end - c) as f32 * cell_w, cell_h));
            if look.bg != DEFAULT_BG {
                painter.rect_filled(run, 0.0, look.bg);
            }
            // Texte : chaque caractère à sa case exacte. Tracer une bande d'un bloc ferait
            // glisser les lettres dès que la largeur réelle d'un glyphe (arrondi au pixel,
            // police de secours pour un accent ou un symbole) diffère de la grille : elles
            // se chevauchaient et cachaient leurs voisines en éditant une ligne.
            for k in c..end {
                let Some(cl) = screen.cell(r, k) else { break };
                if cl.is_wide_continuation() {
                    continue;
                }
                let cl_look = look_of(cl, is_selected(r, k));
                let pos = Pos2::new(origin.x + k as f32 * cell_w, y);
                draw_glyph(&painter, pos, &cl.contents(), &font, cl_look.fg, cl_look.bold);
                if cl_look.underline {
                    let width = if cl.is_wide() { 2.0 } else { 1.0 } * cell_w;
                    let y_u = y + cell_h - 1.0;
                    painter.line_segment([Pos2::new(pos.x, y_u), Pos2::new(pos.x + width, y_u)], (1.0, cl_look.fg));
                }
            }
            c = end;
        }
    }

    // Curseur : bloc plein si le terminal a le focus, contour sinon ; masqué par l'application
    // (vim le dessine lui-même) ou quand on remonte dans l'historique.
    if !screen.hide_cursor() && screen.scrollback() == 0 {
        let (cr, cc) = screen.cursor_position();
        let cur = Rect::from_min_size(
            Pos2::new(origin.x + cc as f32 * cell_w, origin.y + cr as f32 * cell_h),
            Vec2::new(cell_w, cell_h),
        );
        if focused {
            // Bloc plein, et le caractère dessous redessiné en couleur inverse : le curseur
            // ne doit jamais cacher la lettre sur laquelle il se trouve.
            let cell = screen.cell(cr, cc);
            let wide = cell.is_some_and(|c| c.is_wide());
            let cur = if wide { Rect::from_min_size(cur.min, Vec2::new(2.0 * cell_w, cell_h)) } else { cur };
            painter.rect_filled(cur, 0.0, CURSOR_COLOR);
            if let Some(cell) = cell {
                draw_glyph(&painter, cur.min, &cell.contents(), &font, DEFAULT_BG, cell.bold());
            }
        } else {
            painter.rect_stroke(cur, 0.0, (1.0, Color32::from_white_alpha(120)), egui::StrokeKind::Inside);
        }
    }

    // ── Menu contextuel : Copier / Coller ─────────────────────────────────────
    let has_selection = !state.selected_text.is_empty();
    let mut menu_copy = false;
    let mut menu_paste = false;
    resp.context_menu(|ui| {
        let copy = ui.add_enabled(has_selection, egui::Button::new(&lang.term_copy)).on_disabled_hover_text(&lang.term_copy_hint);
        if copy.clicked() {
            menu_copy = true;
            ui.close_menu();
        }
        if ui.button(&lang.term_paste).clicked() {
            menu_paste = true;
            ui.close_menu();
        }
    });
    if menu_copy {
        ui.ctx().copy_text(state.selected_text.clone());
    }
    if menu_paste {
        paste_clipboard(state, &mut to_send);
    }

    history_helper(state, ui, rect, lang, &mut to_send);
    upload_popup(state, ui, lang);

    if to_send.is_empty() {
        None
    } else {
        // Toute saisie ramène en bas de l'historique de défilement et efface la sélection.
        state.parser.screen_mut().set_scrollback(0);
        state.selection = None;
        Some(to_send)
    }
}

/// Couleur du curseur (bloc plein quand le terminal a le focus).
const CURSOR_COLOR: Color32 = Color32::from_rgb(200, 205, 212);

/// Un caractère d'une case (rien pour une case vide ou une espace). Pas de police grasse
/// monospace : le gras est une double frappe décalée.
fn draw_glyph(painter: &egui::Painter, pos: Pos2, text: &str, font: &FontId, color: Color32, bold: bool) {
    if text.trim().is_empty() {
        return;
    }
    painter.text(pos, Align2::LEFT_TOP, text, font.clone(), color);
    if bold {
        painter.text(pos + Vec2::new(0.6, 0.0), Align2::LEFT_TOP, text, font.clone(), color);
    }
}

/// Lit le presse-papiers système et ajoute le texte (avec bracketed paste si demandé).
fn paste_clipboard(state: &mut TerminalState, out: &mut Vec<u8>) {
    if let Some(text) = arboard::Clipboard::new().ok().and_then(|mut c| c.get_text().ok()) {
        if !text.is_empty() {
            out.extend(state.paste_payload(&text));
            state.typed.clear();
        }
    }
}

/// Aide « historique » (Ctrl+Maj+R) : liste filtrable dont le choix est inséré dans le terminal
/// (sans Entrée : l'utilisateur relit et valide).
fn history_helper(state: &mut TerminalState, ui: &mut Ui, rect: Rect, lang: &Lang, to_send: &mut Vec<u8>) {
    if !state.show_history {
        return;
    }
    let hist = filter_history(&state.session_history, &state.history_filter);
    let mut chosen: Option<String> = None;
    let mut close = ui.input(|i| i.key_pressed(Key::Escape));
    egui::Area::new(egui::Id::new("term_history_helper"))
        .order(egui::Order::Foreground)
        .fixed_pos(Pos2::new(rect.left() + 12.0, (rect.bottom() - 260.0).max(rect.top())))
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_width((rect.width() - 24.0).clamp(240.0, 640.0));
                ui.label(egui::RichText::new(Lang::fmt(&lang.term_history, &[
                    ("i", &hist.len().min(1).to_string()),
                    ("n", &hist.len().to_string()),
                ])).small().weak());
                let edit = ui.add(egui::TextEdit::singleline(&mut state.history_filter).desired_width(f32::INFINITY));
                if state.history_focus_pending {
                    edit.request_focus();
                    state.history_focus_pending = false;
                }
                egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                    for cmd in &hist {
                        if ui.selectable_label(false, egui::RichText::new(cmd).monospace()).clicked() {
                            chosen = Some(cmd.clone());
                        }
                    }
                });
                if edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    chosen = hist.first().cloned();
                }
            });
        });
    if let Some(cmd) = chosen {
        // À l'invite du shell : la ligne en cours est d'abord vidée (Ctrl+E fin de ligne,
        // Ctrl+U efface jusqu'au début), sinon la commande s'ajouterait à ce qui était tapé.
        if !state.parser.screen().alternate_screen() {
            to_send.extend_from_slice(&[0x05, 0x15]);
        }
        to_send.extend_from_slice(cmd.as_bytes());
        state.typed = cmd;
        close = true;
    }
    if close {
        state.show_history = false;
    }
}

/// Fenêtre de confirmation d'un transfert de fichier glissé sur le terminal.
fn upload_popup(state: &mut TerminalState, ui: &mut Ui, lang: &Lang) {
    let Some(pending) = &mut state.dropped_file else { return };
    let (mut confirmed, mut cancelled) = (false, false);
    egui::Window::new(&lang.term_upload_title)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ui.ctx(), |ui| {
            egui::Grid::new("upload_grid").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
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

// ─── Tests ────────────────────────────────────────────────────────────────────

/// Dossier affiché par une invite `utilisateur@hôte:chemin$` (ou `#`), forme par défaut de
/// bash sur Debian, Ubuntu, Raspberry Pi OS… (`~` = dossier personnel). Les invites qui
/// n'affichent que le nom du dossier (`[user@hôte www]$`) ne disent pas où l'on est : `None`.
pub fn prompt_dir(line: &str) -> Option<String> {
    let line = line.trim_end();
    let body = line.strip_suffix('$').or_else(|| line.strip_suffix('#'))?.trim_end();
    let (who, path) = body.split_once(':')?;
    // « utilisateur@hôte », sans espace (sinon ce n'est pas une invite, mais une sortie).
    let who = who.rsplit(char::is_whitespace).next().unwrap_or(who);
    if !who.contains('@') || who.starts_with('@') || who.ends_with('@') {
        return None;
    }
    let path = path.trim();
    (path.starts_with('/') || path == "~" || path.starts_with("~/")).then(|| path.to_string())
}

/// Remplace `~` par le dossier personnel ; sans dossier personnel connu, `None`.
pub fn expand_home(path: &str, home: Option<&str>) -> Option<String> {
    match path.strip_prefix('~') {
        Some(rest) => home.map(|h| format!("{}{rest}", h.trim_end_matches('/'))).map(|p| if p.is_empty() { "/".into() } else { p }),
        None => Some(path.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Terminal 20x5 pour des assertions lisibles.
    fn term() -> TerminalState {
        let mut t = TerminalState::new();
        t.parser.screen_mut().set_size(5, 20);
        t.pty_size = (20, 5);
        t
    }

    fn row(t: &TerminalState, r: u16) -> String {
        t.screen().contents_between(r, 0, r, 20).trim_end().to_string()
    }

    #[test]
    fn text_and_cursor_moves() {
        let mut t = term();
        t.feed(b"hello\r\nworld\x1b[1;3HXY");
        assert_eq!(row(&t, 0), "heXYo");
        assert_eq!(row(&t, 1), "world");
        assert_eq!(t.screen().cursor_position(), (0, 4));
    }

    #[test]
    fn editing_a_recalled_command_keeps_every_character() {
        // Commande rappelée (flèche haut), puis édition au milieu comme le fait bash/readline :
        // flèches (retour arrière), insertion (ESC[@), suppression (ESC[P), réécriture de la fin.
        let mut t = term();
        t.feed(b"$ ls -la /etc");
        t.feed(b"\x08\x08\x08\x08"); // curseur sur « /etc »
        t.feed(b"\x1b[1@X");
        assert_eq!(row(&t, 0), "$ ls -la X/etc");
        t.feed(b"\x08\x1b[P");
        assert_eq!(row(&t, 0), "$ ls -la /etc");
        // readline sans ESC[@ : réécrit la fin puis recule.
        t.feed(b"Y/etc\x08\x08\x08\x08");
        assert_eq!(row(&t, 0), "$ ls -la Y/etc");
        // Ligne remplacée par une commande plus courte de l'historique : fin effacée (ESC[K).
        t.feed(b"\r$ pwd\x1b[K");
        assert_eq!(row(&t, 0), "$ pwd");
        assert_eq!(t.screen().cursor_position(), (0, 5));
    }

    #[test]
    fn clear_screen_and_erase_line() {
        let mut t = term();
        t.feed(b"abc\r\ndef\x1b[2J\x1b[Hx");
        assert_eq!(row(&t, 0), "x");
        assert_eq!(row(&t, 1), "");
        t.feed(b"\x1b[1;1Hprompt$ command\x1b[1;9H\x1b[K");
        assert_eq!(row(&t, 0), "prompt$");
    }

    #[test]
    fn vim_like_alternate_screen_restores_the_shell() {
        let mut t = term();
        t.feed(b"$ vim file\r\n");
        t.feed(b"\x1b[?1049h\x1b[2J\x1b[H~\r\n~\x1b[5;1H-- INSERT --");
        assert!(t.screen().alternate_screen());
        assert_eq!(row(&t, 4), "-- INSERT --");
        assert_eq!(row(&t, 0), "~");
        t.feed(b"\x1b[?1049l");
        assert!(!t.screen().alternate_screen());
        assert_eq!(row(&t, 0), "$ vim file");
    }

    #[test]
    fn scroll_region_keeps_status_line_fixed() {
        let mut t = term();
        // Région de défilement lignes 1-4, ligne 5 = barre d'état (comme less/nano).
        t.feed(b"\x1b[5;1Hstatus\x1b[1;4r\x1b[4;1Ha\r\nb\r\nc");
        assert_eq!(row(&t, 4), "status");
        assert_eq!(row(&t, 3), "c");
        assert_eq!(row(&t, 2), "b");
    }

    #[test]
    fn colours_256_truecolor_and_attributes() {
        let mut t = term();
        t.feed(b"\x1b[38;5;196;48;2;1;2;3;1;4mX\x1b[0mY");
        let c = t.screen().cell(0, 0).unwrap();
        assert_eq!(color(c.fgcolor(), DEFAULT_FG), palette_256(196));
        assert_eq!(color(c.bgcolor(), DEFAULT_BG), Color32::from_rgb(1, 2, 3));
        assert!(c.bold() && c.underline());
        let d = t.screen().cell(0, 1).unwrap();
        assert!(!d.bold() && d.fgcolor() == vt100::Color::Default);
        t.feed(b"\x1b[7mI");
        assert!(t.screen().cell(0, 2).unwrap().inverse());
    }

    #[test]
    fn utf8_and_wide_characters_take_two_cells() {
        let mut t = term();
        t.feed("é日本x".as_bytes());
        assert_eq!(t.screen().cell(0, 0).unwrap().contents(), "é");
        assert!(t.screen().cell(0, 1).unwrap().is_wide());
        assert!(t.screen().cell(0, 2).unwrap().is_wide_continuation());
        assert_eq!(t.screen().cell(0, 5).unwrap().contents(), "x");
        // Séquence UTF-8 coupée entre deux paquets réseau.
        let mut t = term();
        let bytes = "日".as_bytes();
        t.feed(&bytes[..2]);
        t.feed(&bytes[2..]);
        assert_eq!(t.screen().cell(0, 0).unwrap().contents(), "日");
    }

    #[test]
    fn modes_are_tracked() {
        let mut t = term();
        t.feed(b"\x1b[?1h\x1b[?2004h");
        assert!(t.screen().application_cursor());
        assert!(t.screen().bracketed_paste());
        t.feed(b"\x1b[?25l");
        assert!(t.screen().hide_cursor());
    }

    #[test]
    fn scrollback_keeps_old_lines() {
        let mut t = term();
        for i in 0..30 {
            t.feed(format!("line{i}\r\n").as_bytes());
        }
        t.parser.screen_mut().set_scrollback(10);
        assert_eq!(t.screen().scrollback(), 10);
        assert!(row(&t, 0).starts_with("line"));
        t.parser.screen_mut().set_scrollback(0);
    }

    #[test]
    fn resize_changes_the_grid() {
        let mut t = term();
        t.resize(40, 10);
        assert_eq!(t.screen().size(), (10, 40));
        assert_eq!(t.pty_size, (40, 10));
    }

    #[test]
    fn selection_text_spans_rows() {
        let mut t = term();
        t.feed(b"abcdef\r\nghijkl");
        let p = |line, col| TextPoint { line, col };
        t.selection = Some((p(0, 3), p(1, 2)));
        assert_eq!(t.selection_text(), "def\ngh");
        // Sens inverse : même résultat.
        t.selection = Some((p(1, 2), p(0, 3)));
        assert_eq!(t.selection_text(), "def\ngh");
        // Frontières égales : rien.
        t.selection = Some((p(0, 2), p(0, 2)));
        assert_eq!(t.selection_text(), "");
    }

    #[test]
    fn selection_follows_the_text_when_scrolling() {
        let mut t = term();
        for i in 0..30 {
            t.feed(format!("ligne {i}\r\n").as_bytes());
        }
        // Sélection de la ligne du haut de l'écran, puis défilement de 3 lignes vers le haut.
        let top = t.screen().contents_between(0, 0, 0, 20).trim_end().to_string();
        t.selection = Some((t.text_point(0, 0), t.text_point(0, 20)));
        t.parser.screen_mut().set_scrollback(3);
        // Le même texte est maintenant 3 lignes plus bas à l'écran, et reste sélectionné.
        assert_eq!(t.screen_row(t.selection.unwrap().0.line), Some(3));
        assert_eq!(t.selection_text(), top);
        // Le défilement de l'utilisateur n'est pas changé par la lecture du texte.
        assert_eq!(t.screen().scrollback(), 3);
        // Sélection qui commence dans l'historique, sortie de l'écran une fois revenu en bas.
        t.selection = Some((t.text_point(0, 0), t.text_point(1, 20)));
        t.parser.screen_mut().set_scrollback(0);
        assert_eq!(t.screen_row(t.selection.unwrap().0.line), None);
        let text = t.selection_text();
        assert_eq!(text.lines().count(), 2);
        assert!(text.starts_with("ligne "));
    }

    #[test]
    fn double_click_selects_the_whole_line_with_its_wrapped_part() {
        let mut t = term();
        let cols = t.screen().size().1 as usize;
        let long = "x".repeat(cols + 5);
        t.feed(format!("court\r\n{long}\r\nfin").as_bytes());
        assert_eq!(t.select_line(0), "court");
        // La ligne longue occupe deux lignes d'écran : un double-clic sur la seconde la prend entière.
        assert_eq!(t.select_line(2), long);
    }

    #[test]
    fn password_prompt_is_detected_and_not_recorded() {
        let mut t = term();
        t.feed(b"Password: ");
        assert!(t.secret_prompt());
        for b in b"hunter2" {
            t.track_typing(&[*b], false);
        }
        t.track_typing(b"\r", true);
        assert!(t.session_history.is_empty());
        t.feed(b"\r\nbob@host:~$ ");
        assert!(!t.secret_prompt());
    }

    #[test]
    fn commands_are_recorded_at_the_shell_but_not_in_fullscreen() {
        let mut t = term();
        t.feed(b"$ ");
        for b in b"ls -l" {
            t.track_typing(&[*b], false);
        }
        t.track_typing(b"\r", true);
        assert_eq!(t.session_history.front().map(String::as_str), Some("ls -l"));
        assert!(t.pending_history_save);
        t.feed(b"\x1b[?1049h");
        t.track_typing(b":q", false);
        t.track_typing(b"\r", true);
        assert_eq!(t.session_history.len(), 1);
    }

    #[test]
    fn status_line_leaves_the_alternate_screen() {
        let mut t = term();
        t.feed(b"\x1b[?1049h\x1b[?25l");
        t.status_line(31, "fin");
        assert!(!t.screen().alternate_screen());
        assert!(!t.screen().hide_cursor());
    }

    #[test]
    fn the_shell_directory_is_read_from_the_prompt() {
        assert_eq!(prompt_dir("alice@serveur:/var/www/site$ ").as_deref(), Some("/var/www/site"));
        assert_eq!(prompt_dir("root@vps:~# ").as_deref(), Some("~"));
        assert_eq!(prompt_dir("pi@raspberrypi:~/projets $ ").as_deref(), Some("~/projets"));
        // Couleurs retirées par le terminal : reste « (venv) user@hôte:chemin$ ».
        assert_eq!(prompt_dir("(venv) bob@dev:/opt/app$").as_deref(), Some("/opt/app"));
        // Pas des invites.
        assert_eq!(prompt_dir("[bob@centos www]$ "), None);
        assert_eq!(prompt_dir("Total: 5$"), None);
        assert_eq!(prompt_dir("ls -la"), None);
        assert_eq!(prompt_dir("mysql> "), None);
        assert_eq!(expand_home("~/projets", Some("/home/pi")).as_deref(), Some("/home/pi/projets"));
        assert_eq!(expand_home("~", Some("/root")).as_deref(), Some("/root"));
        assert_eq!(expand_home("~", None), None);
        assert_eq!(expand_home("/srv", None).as_deref(), Some("/srv"));
    }

    #[test]
    fn current_dir_follows_the_prompt_under_the_cursor() {
        let mut t = TerminalState::new();
        t.feed(b"alice@serveur:~$ cd /var/www\r\nalice@serveur:/var/www$ ");
        assert_eq!(t.current_dir().as_deref(), Some("/var/www"));
        // Éditeur plein écran : on ne devine rien.
        t.feed(b"\x1b[?1049h");
        assert_eq!(t.current_dir(), None);
    }

    #[test]
    fn pasting_at_a_password_prompt_sends_the_bare_text() {
        let mut t = term();
        // Le shell a demandé le « bracketed paste », puis une invite de mot de passe s'affiche.
        t.feed(b"\x1b[?2004hPassword: "); // terminal de test : 20 colonnes
        assert!(t.secret_prompt());
        assert_eq!(t.paste_payload("S3cret!\n"), b"S3cret!");
        // Invite ordinaire : le collage garde ses marqueurs.
        t.feed(b"\r\nal@srv:~$ ");
        assert!(!t.secret_prompt());
        assert_eq!(t.paste_payload("ls"), b"\x1b[200~ls\x1b[201~");
    }
}
