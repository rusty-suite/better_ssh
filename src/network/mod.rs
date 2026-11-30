/// Module réseau : scan de plages IP, détection SSH, DNS inverse, sessions Telnet,
/// liaisons série (ports COM).
pub mod scanner;
pub mod serial;
pub mod telnet;

pub use serial::SerialSession;
pub use telnet::TelnetSession;
