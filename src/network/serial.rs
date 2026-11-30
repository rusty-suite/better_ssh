//! Liaison série : port COM sous Windows, `/dev/ttyUSB0`, `/dev/ttyACM0`… sous Linux.
//! Sert à la console d'un commutateur, d'un routeur, d'un onduleur, d'une carte Arduino…
//!
//! Même interface que Telnet (`SessionCommand` / `SessionEvent`) : l'onglet, le terminal
//! et la barre d'état fonctionnent sans code spécifique. La bibliothèque `serialport` est
//! bloquante : la session tourne dans un thread dédié (pas dans tokio), avec un délai de
//! lecture court pour rester réactive aux commandes de l'interface.
use anyhow::Context;
use crossbeam_channel::{Receiver, Sender, TryRecvError};
use serde::{Deserialize, Serialize};
use std::io::{ErrorKind, Read, Write};
use std::time::Duration;

use crate::ssh::session::{ConnectStep, EndReason, SessionCommand, SessionError, SessionEvent};

/// Vitesses proposées dans la liste (toute autre valeur reste saisissable).
pub const BAUD_RATES: &[u32] = &[300, 1200, 2400, 4800, 9600, 19200, 38400, 57600, 115200, 230400, 460800, 921600];

/// Délai de lecture : la boucle reprend la main au moins toutes les 50 ms pour traiter
/// la saisie et la déconnexion.
const READ_TIMEOUT: Duration = Duration::from_millis(50);

// ─── Réglages ─────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Parity {
    #[default]
    None,
    Odd,
    Even,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum StopBits {
    #[default]
    One,
    Two,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FlowControl {
    #[default]
    None,
    /// XON / XOFF.
    Software,
    /// RTS / CTS.
    Hardware,
}

/// Ce qu'envoie la touche Entrée : la plupart des consoles attendent CR, certains
/// microcontrôleurs LF ou CR+LF.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LineEnding {
    #[default]
    Cr,
    Lf,
    CrLf,
}

impl LineEnding {
    pub const ALL: [LineEnding; 3] = [LineEnding::Cr, LineEnding::Lf, LineEnding::CrLf];

    pub fn label(self) -> &'static str {
        match self {
            Self::Cr => "CR (\\r)",
            Self::Lf => "LF (\\n)",
            Self::CrLf => "CR+LF (\\r\\n)",
        }
    }

    fn bytes(self) -> &'static [u8] {
        match self {
            Self::Cr => b"\r",
            Self::Lf => b"\n",
            Self::CrLf => b"\r\n",
        }
    }
}

/// Réglages d'une liaison série ; les derniers utilisés sont gardés dans `config.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SerialSettings {
    /// Nom du port (« COM3 », « /dev/ttyUSB0 »).
    pub port: String,
    pub baud: u32,
    /// Bits de données, de 5 à 8.
    pub data_bits: u8,
    pub parity: Parity,
    pub stop_bits: StopBits,
    pub flow_control: FlowControl,
    pub line_ending: LineEnding,
    /// Affiche localement ce qui est tapé, pour les appareils qui ne renvoient pas l'écho.
    pub local_echo: bool,
}

impl Default for SerialSettings {
    /// 9600 bauds, 8 bits, sans parité, 1 bit d'arrêt (« 8N1 ») : le réglage des consoles
    /// Cisco, HP, Ubiquiti… et de la plupart des appareils.
    fn default() -> Self {
        Self {
            port: String::new(),
            baud: 9600,
            data_bits: 8,
            parity: Parity::None,
            stop_bits: StopBits::One,
            flow_control: FlowControl::None,
            line_ending: LineEnding::Cr,
            local_echo: false,
        }
    }
}

impl SerialSettings {
    /// Notation habituelle : « 9600 8N1 ».
    pub fn summary(&self) -> String {
        let parity = match self.parity {
            Parity::None => 'N',
            Parity::Odd => 'O',
            Parity::Even => 'E',
        };
        let stop = match self.stop_bits {
            StopBits::One => 1,
            StopBits::Two => 2,
        };
        format!("{} {}{parity}{stop}", self.baud, self.data_bits)
    }

    fn builder(&self) -> serialport::SerialPortBuilder {
        let data_bits = match self.data_bits {
            5 => serialport::DataBits::Five,
            6 => serialport::DataBits::Six,
            7 => serialport::DataBits::Seven,
            _ => serialport::DataBits::Eight,
        };
        let parity = match self.parity {
            Parity::None => serialport::Parity::None,
            Parity::Odd => serialport::Parity::Odd,
            Parity::Even => serialport::Parity::Even,
        };
        let stop_bits = match self.stop_bits {
            StopBits::One => serialport::StopBits::One,
            StopBits::Two => serialport::StopBits::Two,
        };
        let flow = match self.flow_control {
            FlowControl::None => serialport::FlowControl::None,
            FlowControl::Software => serialport::FlowControl::Software,
            FlowControl::Hardware => serialport::FlowControl::Hardware,
        };
        serialport::new(self.port.trim(), self.baud)
            .data_bits(data_bits)
            .parity(parity)
            .stop_bits(stop_bits)
            .flow_control(flow)
            .timeout(READ_TIMEOUT)
    }
}

// ─── Ports disponibles ────────────────────────────────────────────────────────

/// Port détecté : nom et description (adaptateur USB, Bluetooth…).
#[derive(Debug, Clone, PartialEq)]
pub struct PortInfo {
    pub name: String,
    pub detail: String,
}

/// Ports série présents, triés dans l'ordre naturel (COM2 avant COM10). Liste vide si
/// l'énumération échoue : le nom reste saisissable à la main.
pub fn list_ports() -> Vec<PortInfo> {
    let mut ports: Vec<PortInfo> = serialport::available_ports()
        .unwrap_or_default()
        .into_iter()
        .map(|p| PortInfo { detail: describe(&p.port_type), name: p.port_name })
        .collect();
    ports.sort_by_key(|p| natural_key(&p.name));
    ports.dedup_by(|a, b| a.name == b.name);
    ports
}

fn describe(kind: &serialport::SerialPortType) -> String {
    match kind {
        serialport::SerialPortType::UsbPort(u) => {
            let name = [u.manufacturer.as_deref(), u.product.as_deref()]
                .into_iter()
                .flatten()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            let ids = format!("USB {:04X}:{:04X}", u.vid, u.pid);
            if name.is_empty() { ids } else { format!("{name} ({ids})") }
        }
        serialport::SerialPortType::BluetoothPort => "Bluetooth".into(),
        serialport::SerialPortType::PciPort => "PCI".into(),
        serialport::SerialPortType::Unknown => String::new(),
    }
}

/// Clé de tri « naturelle » : préfixe puis numéro final (COM2 < COM10, ttyUSB1 < ttyUSB12).
fn natural_key(name: &str) -> (String, u64, String) {
    let digits = name.chars().rev().take_while(char::is_ascii_digit).count();
    let (prefix, number) = name.split_at(name.len() - digits);
    (prefix.to_lowercase(), number.parse().unwrap_or(0), name.to_string())
}

// ─── Saisie ───────────────────────────────────────────────────────────────────

/// Remplace la touche Entrée (CR envoyé par le terminal) par la fin de ligne choisie.
pub fn translate_input(data: &[u8], ending: LineEnding) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    for &b in data {
        if b == b'\r' {
            out.extend_from_slice(ending.bytes());
        } else {
            out.push(b);
        }
    }
    out
}

/// Écho local de la saisie : Entrée passe à la ligne, Retour arrière efface le caractère.
pub fn local_echo(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    for &b in data {
        match b {
            b'\r' => out.extend_from_slice(b"\r\n"),
            0x08 | 0x7f => out.extend_from_slice(b"\x08 \x08"),
            _ => out.push(b),
        }
    }
    out
}

// ─── Session ──────────────────────────────────────────────────────────────────

/// Liaison série ouverte dans un onglet : même interface que `TelnetSession`.
pub struct SerialSession {
    cmd_tx: Sender<SessionCommand>,
    event_rx: Receiver<SessionEvent>,
}

impl SerialSession {
    /// Ouvre le port en arrière-plan ; le résultat arrive en `Connected` ou `Error`.
    pub fn connect(settings: SerialSettings) -> Self {
        let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded::<SessionCommand>();
        let (event_tx, event_rx) = crossbeam_channel::unbounded::<SessionEvent>();
        let spawned = std::thread::Builder::new().name("serial".into()).spawn({
            let etx = event_tx.clone();
            move || {
                if let Err(e) = run_serial(&settings, &cmd_rx, &etx) {
                    log::warn!("Liaison série terminée en erreur : {e:#}");
                    let _ = etx.send(SessionEvent::Error(SessionError::from_anyhow(&e)));
                }
            }
        });
        if let Err(e) = spawned {
            let e = anyhow::Error::new(e).context(ConnectStep::SerialOpen);
            let _ = event_tx.send(SessionEvent::Error(SessionError::from_anyhow(&e)));
        }
        Self { cmd_tx, event_rx }
    }

    pub fn send_input(&self, data: Vec<u8>) {
        let _ = self.cmd_tx.send(SessionCommand::SendInput(data));
    }

    pub fn try_recv(&self) -> Option<SessionEvent> {
        self.event_rx.try_recv().ok()
    }

    pub fn disconnect(&self) {
        let _ = self.cmd_tx.send(SessionCommand::Disconnect);
    }
}

fn run_serial(settings: &SerialSettings, cmd_rx: &Receiver<SessionCommand>, event_tx: &Sender<SessionEvent>) -> anyhow::Result<()> {
    let mut port = settings.builder().open().context(ConnectStep::SerialOpen)?;
    let _ = event_tx.send(SessionEvent::Connected);
    let mut buf = [0u8; 4096];
    loop {
        loop {
            match cmd_rx.try_recv() {
                Ok(SessionCommand::SendInput(data)) => {
                    port.write_all(&translate_input(&data, settings.line_ending))?;
                    port.flush()?;
                    if settings.local_echo {
                        let _ = event_tx.send(SessionEvent::Data(local_echo(&data)));
                    }
                }
                Ok(SessionCommand::Disconnect) => {
                    let _ = event_tx.send(SessionEvent::Disconnected(EndReason::ByUser));
                    return Ok(());
                }
                // Redimensionnement et SFTP ne s'appliquent pas à une liaison série.
                Ok(_) => {}
                Err(TryRecvError::Empty) => break,
                // Onglet fermé : la session est abandonnée, le port est libéré.
                Err(TryRecvError::Disconnected) => return Ok(()),
            }
        }
        match port.read(&mut buf) {
            Ok(0) => {}
            Ok(n) => {
                let _ = event_tx.send(SessionEvent::Data(buf[..n].to_vec()));
            }
            Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock | ErrorKind::Interrupted) => {}
            // Adaptateur débranché, port fermé par le système…
            Err(e) => return Err(e.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_uses_the_usual_notation() {
        assert_eq!(SerialSettings::default().summary(), "9600 8N1");
        let s = SerialSettings { baud: 115200, data_bits: 7, parity: Parity::Even, stop_bits: StopBits::Two, ..Default::default() };
        assert_eq!(s.summary(), "115200 7E2");
    }

    #[test]
    fn enter_key_follows_the_line_ending() {
        assert_eq!(translate_input(b"show ver\r", LineEnding::Cr), b"show ver\r");
        assert_eq!(translate_input(b"ls\r", LineEnding::Lf), b"ls\n");
        assert_eq!(translate_input(b"a\rb\r", LineEnding::CrLf), b"a\r\nb\r\n");
    }

    #[test]
    fn echo_breaks_lines_and_erases() {
        assert_eq!(local_echo(b"ab\x7f\r"), b"ab\x08 \x08\r\n");
    }

    #[test]
    fn ports_sort_naturally() {
        let mut names = vec!["COM10", "COM2", "/dev/ttyUSB1", "COM1", "/dev/ttyACM0"];
        names.sort_by_key(|n| natural_key(n));
        assert_eq!(names, vec!["/dev/ttyACM0", "/dev/ttyUSB1", "COM1", "COM2", "COM10"]);
    }

    #[test]
    fn settings_survive_a_config_round_trip() {
        let s = SerialSettings { port: "COM4".into(), baud: 115200, flow_control: FlowControl::Hardware, local_echo: true, ..Default::default() };
        let text = toml::to_string(&s).unwrap();
        assert_eq!(toml::from_str::<SerialSettings>(&text).unwrap(), s);
        // Réglage absent d'un ancien config.toml : valeurs par défaut.
        assert_eq!(toml::from_str::<SerialSettings>("").unwrap(), SerialSettings::default());
    }

    /// Port inexistant : erreur traduite « impossible d'ouvrir », jamais de panique.
    #[test]
    fn missing_port_gives_a_serial_error() {
        let s = SerialSession::connect(SerialSettings { port: "COM_INEXISTANT_RUSTY".into(), ..Default::default() });
        let ev = s.event_rx.recv_timeout(Duration::from_secs(5)).expect("événement");
        match ev {
            SessionEvent::Error(err) => assert_eq!(err.step, Some(ConnectStep::SerialOpen)),
            _ => panic!("erreur attendue"),
        }
    }
}
