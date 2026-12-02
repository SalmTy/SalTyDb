//! Sending one plain-text message through a mail server (SMTP), for fault
//! reports: connect, protect the connection as configured, sign in when a
//! user is given, hand the message over. Nothing more of the protocol.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use crate::config::{EmailConfig, MailSecurity};
use base64::Engine;

const CONNECT: Duration = Duration::from_secs(15);
const ANSWER: Duration = Duration::from_secs(30);

pub struct Mail<'a> {
    pub subject: &'a str,
    pub body: &'a str,
    /// Seconds since 1970, for the `Date` header.
    pub time: u64,
    /// What makes the message's id unique.
    pub id: &'a str,
}

trait Wire: Read + Write + std::fmt::Debug + 'static {}
impl<T: Read + Write + std::fmt::Debug + 'static> Wire for T {}

struct Conversation {
    wire: BufReader<Box<dyn Wire>>,
}

impl Conversation {
    /// The server's answer: its last line's code and all its text. An
    /// answer runs over lines `250-...` up to one `250 ...`.
    fn answer(&mut self) -> Result<(u16, String), String> {
        let mut text = String::new();
        loop {
            let mut line = String::new();
            let n = self.wire.read_line(&mut line).map_err(|e| format!("no answer from the mail server: {e}"))?;
            if n == 0 {
                return Err("the mail server closed the connection".into());
            }
            let line = line.trim_end();
            text.push_str(line);
            text.push('\n');
            if text.len() > 64 * 1024 {
                return Err("the mail server's answer does not end".into());
            }
            let code = line.get(..3).and_then(|c| c.parse::<u16>().ok());
            match (code, line.as_bytes().get(3)) {
                (Some(code), None | Some(b' ')) => return Ok((code, text)),
                (Some(_), Some(b'-')) => {}
                _ => return Err(format!("not a mail server's answer: {line}")),
            }
        }
    }

    fn say(&mut self, line: &str) -> Result<(), String> {
        let w = self.wire.get_mut();
        w.write_all(line.as_bytes())
            .and_then(|()| w.write_all(b"\r\n"))
            .and_then(|()| w.flush())
            .map_err(|e| format!("cannot write to the mail server: {e}"))
    }

    /// Says a line and takes the answer, which must be of the class
    /// `want` (2: done, 3: go on). `what` names the step in the error;
    /// the line itself may hold the password.
    fn step(&mut self, line: &str, want: u16, what: &str) -> Result<String, String> {
        self.say(line)?;
        let (code, text) = self.answer()?;
        if code / 100 != want {
            return Err(format!("the mail server refused {what}: {}", text.trim()));
        }
        Ok(text)
    }
}

fn connect(cfg: &EmailConfig) -> Result<TcpStream, String> {
    let at = format!("{}:{}", cfg.server, cfg.port);
    let mut last = format!("{at} is no address");
    for addr in at.to_socket_addrs().map_err(|e| format!("cannot find {at}: {e}"))? {
        match TcpStream::connect_timeout(&addr, CONNECT) {
            Ok(s) => {
                s.set_read_timeout(Some(ANSWER)).map_err(|e| e.to_string())?;
                s.set_write_timeout(Some(ANSWER)).map_err(|e| e.to_string())?;
                return Ok(s);
            }
            Err(e) => last = format!("cannot connect to {at}: {e}"),
        }
    }
    Err(last)
}

/// TLS over a connection: a new one, or one that began plain (after
/// `STARTTLS`).
fn secured<S: Wire>(cfg: &EmailConfig, plain: S) -> Result<Box<dyn Wire>, String> {
    let name = rustls::pki_types::ServerName::try_from(cfg.server.clone())
        .map_err(|e| format!("'{}' is no name to check a certificate against: {e}", cfg.server))?;
    let conn = rustls::ClientConnection::new(crate::outbound_tls::client_config(), name)
        .map_err(|e| format!("TLS with {} failed: {e}", cfg.server))?;
    let mut stream = rustls::StreamOwned::new(conn, plain);
    // (The handshake now, so that a failure is told as one, not as a
    // mail server that does not answer.)
    while stream.conn.is_handshaking() {
        stream.conn.complete_io(&mut stream.sock).map_err(|e| format!("TLS with {} failed: {e}", cfg.server))?;
    }
    Ok(Box::new(stream))
}

/// The name this machine gives the mail server.
fn own_name() -> String {
    let name = crate::reports::host_name();
    if !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.')) {
        name
    } else {
        "localhost".into()
    }
}

/// A header's text: as it is when it is plain ASCII, else as an encoded
/// word. Never a line break (a header ends there).
fn header_text(s: &str) -> String {
    let s: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    if s.is_ascii() {
        return s;
    }
    // (Encoded words are at most 75 characters: 30 bytes of text each,
    // cut between characters.)
    let mut words = Vec::new();
    let mut chunk = String::new();
    for c in s.chars() {
        if chunk.len() + c.len_utf8() > 30 {
            words.push(std::mem::take(&mut chunk));
        }
        chunk.push(c);
    }
    words.push(chunk);
    let b64 = base64::engine::general_purpose::STANDARD;
    words.iter().map(|w| format!("=?UTF-8?B?{}?=", b64.encode(w))).collect::<Vec<_>>().join("\r\n ")
}

/// `Thu, 19 Nov 2026 11:09:05 +0000`.
pub fn date_header(secs: u64) -> String {
    let saltydb_core::time::Utc { year: y, month: m, day: d, hour: h, minute: mi, second: s } =
        saltydb_core::time::utc(secs as i64);
    const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = saltydb_core::time::MONTHS;
    format!(
        "{}, {d:02} {} {y} {h:02}:{mi:02}:{s:02} +0000",
        DAYS[((secs / 86_400) % 7) as usize],
        MONTHS[(m as usize).clamp(1, 12) - 1]
    )
}

/// The message as it goes over the wire: headers, then the text in base64
/// (lines of 76: no line of a report is too long or starts with a dot).
fn message(cfg: &EmailConfig, mail: &Mail<'_>) -> String {
    let b64 = base64::engine::general_purpose::STANDARD.encode(mail.body);
    let domain = cfg.from.rsplit('@').next().unwrap_or("localhost");
    let mut out = format!(
        "From: SalTyDB <{}>\r\nTo: {}\r\nSubject: {}\r\nDate: {}\r\nMessage-ID: <{}@{}>\r\nMIME-Version: 1.0\r\n\
         Content-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\nAuto-Submitted: auto-generated\r\n\r\n",
        cfg.from,
        cfg.to.iter().map(|t| format!("<{t}>")).collect::<Vec<_>>().join(", "),
        header_text(mail.subject),
        date_header(mail.time),
        mail.id.chars().filter(char::is_ascii_alphanumeric).collect::<String>(),
        domain,
    );
    for line in b64.as_bytes().chunks(76) {
        out.push_str(std::str::from_utf8(line).expect("base64 is ASCII"));
        out.push_str("\r\n");
    }
    out
}

fn password(cfg: &EmailConfig) -> Result<String, String> {
    // (Sealed or not: see `saltydb_core::secrets`.)
    match &cfg.password_file {
        Some(f) => saltydb_core::secrets::read_text_file(f)
            .map(|p| p.lines().next().unwrap_or_default().trim_end_matches(['\r', '\n']).to_string())
            .map_err(|e| format!("cannot read {}: {e}", f.display())),
        None => saltydb_core::secrets::open(&cfg.password).map_err(|e| e.to_string()),
    }
}

/// Sends the message to every address of `cfg.to`.
pub fn send(cfg: &EmailConfig, mail: &Mail<'_>) -> Result<(), String> {
    let tcp = connect(cfg)?;
    let wire: Box<dyn Wire> = match cfg.security {
        MailSecurity::Tls => secured(cfg, tcp)?,
        _ => Box::new(tcp),
    };
    let mut c = Conversation { wire: BufReader::new(wire) };
    let (code, text) = c.answer()?;
    if code / 100 != 2 {
        return Err(format!("the mail server is not taking mail: {}", text.trim()));
    }
    let hello = format!("EHLO {}", own_name());
    let mut offers = c.step(&hello, 2, "the greeting")?;
    if cfg.security == MailSecurity::StartTls {
        if !offers.to_ascii_uppercase().contains("STARTTLS") {
            return Err(format!(
                "{} does not offer STARTTLS (Reporting.Email.Security: \"Tls\" or \"None\" may fit it)",
                cfg.server
            ));
        }
        c.step("STARTTLS", 2, "STARTTLS")?;
        // (Nothing the server said before is kept: the conversation
        // starts again inside TLS.)
        let Conversation { wire } = c;
        let tcp = wire.into_inner();
        c = Conversation { wire: BufReader::new(secured(cfg, tcp)?) };
        offers = c.step(&hello, 2, "the greeting")?;
    }
    if !cfg.user.is_empty() {
        let b64 = base64::engine::general_purpose::STANDARD;
        let secret = password(cfg)?;
        let offers = offers.to_ascii_uppercase();
        let auth = offers.lines().find(|l| l[4.min(l.len())..].starts_with("AUTH")).unwrap_or("");
        // (A password is not sent to a server that did not ask for one.)
        if auth.is_empty() {
            return Err(format!(
                "{} does not offer a sign-in (Reporting.Email.User is set: leave it empty for a relay that takes mail without one)",
                cfg.server
            ));
        }
        if auth.contains("PLAIN") || !auth.contains("LOGIN") {
            let token = b64.encode(format!("\0{}\0{secret}", cfg.user));
            c.step(&format!("AUTH PLAIN {token}"), 2, "the sign-in")?;
        } else {
            c.step("AUTH LOGIN", 3, "the sign-in")?;
            c.step(&b64.encode(&cfg.user), 3, "the user name")?;
            c.step(&b64.encode(&secret), 2, "the sign-in")?;
        }
    }
    c.step(&format!("MAIL FROM:<{}>", cfg.from), 2, "the sender")?;
    for to in &cfg.to {
        c.step(&format!("RCPT TO:<{to}>"), 2, &format!("the recipient {to}"))?;
    }
    c.step("DATA", 3, "the message")?;
    let text = message(cfg, mail);
    c.wire.get_mut().write_all(text.as_bytes()).map_err(|e| format!("cannot write to the mail server: {e}"))?;
    c.step(".", 2, "the message")?;
    // (The message is handed over: what the goodbye brings does not matter.)
    let _ = c.say("QUIT");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// A mail server that takes one message and gives back what it was told.
    fn server(auth: bool) -> (u16, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut out = stream.try_clone().unwrap();
            let mut lines = BufReader::new(stream).lines();
            let mut heard = Vec::new();
            out.write_all(b"220 test ready\r\n").unwrap();
            let mut data = false;
            while let Some(Ok(line)) = lines.next() {
                heard.push(line.clone());
                if data {
                    if line == "." {
                        data = false;
                        out.write_all(b"250 taken\r\n").unwrap();
                    }
                    continue;
                }
                let reply: &[u8] = match line.split(' ').next().unwrap_or("") {
                    "EHLO" if auth => b"250-test\r\n250-AUTH PLAIN LOGIN\r\n250 SIZE 1000000\r\n",
                    "EHLO" => b"250-test\r\n250 SIZE 1000000\r\n",
                    "AUTH" => b"235 welcome\r\n",
                    "RCPT" if line.contains("nobody@") => b"550 no such user\r\n",
                    "MAIL" | "RCPT" => b"250 ok\r\n",
                    "DATA" => {
                        data = true;
                        b"354 go on\r\n"
                    }
                    "QUIT" => {
                        out.write_all(b"221 bye\r\n").unwrap();
                        break;
                    }
                    _ => b"500 what\r\n",
                };
                out.write_all(reply).unwrap();
            }
            heard
        });
        (port, handle)
    }

    fn cfg(port: u16, to: &str) -> EmailConfig {
        EmailConfig {
            to: vec![to.into()],
            from: "server@example.org".into(),
            server: "127.0.0.1".into(),
            port,
            security: MailSecurity::None,
            ..Default::default()
        }
    }

    #[test]
    fn a_message_is_handed_over() {
        let (port, handle) = server(true);
        let mut cfg = cfg(port, "ops@example.org");
        cfg.user = "reporter".into();
        cfg.password = "s3cret".into();
        let body = "A panic.\nLine two with a . dot\n".repeat(20);
        send(&cfg, &Mail { subject: "Panic: caf\u{e9} \u{2013} overflow", body: &body, time: 1_795_000_000, id: "R1" })
            .unwrap();
        let heard = handle.join().unwrap();
        let b64 = base64::engine::general_purpose::STANDARD;
        assert!(heard.contains(&format!("AUTH PLAIN {}", b64.encode("\0reporter\0s3cret"))));
        assert!(heard.contains(&"MAIL FROM:<server@example.org>".to_string()));
        assert!(heard.contains(&"RCPT TO:<ops@example.org>".to_string()));
        assert!(heard.iter().any(|l| l.starts_with("Subject: =?UTF-8?B?")));
        assert!(heard.iter().any(|l| l.starts_with("Date: ") && l.ends_with("+0000")));
        // The text, put back together from the lines after the headers.
        let start = heard.iter().position(String::is_empty).unwrap();
        let end = heard.iter().rposition(|l| l == ".").unwrap();
        let text: String = heard[start + 1..end].concat();
        assert!(heard[start + 1..end].iter().all(|l| l.len() <= 76));
        assert_eq!(String::from_utf8(b64.decode(text).unwrap()).unwrap(), body);
    }

    #[test]
    fn a_password_is_not_sent_where_none_was_asked_for() {
        let (port, handle) = server(false);
        let mut cfg = cfg(port, "ops@example.org");
        cfg.user = "reporter".into();
        cfg.password = "s3cret".into();
        let e = send(&cfg, &Mail { subject: "s", body: "b", time: 1_795_000_000, id: "R3" }).unwrap_err();
        assert!(e.contains("does not offer a sign-in"), "{e}");
        let heard = handle.join().unwrap();
        assert!(!heard.iter().any(|l| l.starts_with("AUTH")), "{heard:?}");
    }

    #[test]
    fn a_refusal_says_what_was_refused() {
        let (port, handle) = server(false);
        let e =
            send(&cfg(port, "nobody@example.org"), &Mail { subject: "s", body: "b", time: 0, id: "R2" }).unwrap_err();
        assert!(e.contains("the recipient nobody@example.org") && e.contains("no such user"), "{e}");
        drop(handle);
    }

    #[test]
    fn a_server_without_starttls_is_not_trusted_with_the_message() {
        let (port, handle) = server(false);
        let mut cfg = cfg(port, "ops@example.org");
        cfg.security = MailSecurity::StartTls;
        let e = send(&cfg, &Mail { subject: "s", body: "b", time: 0, id: "R3" }).unwrap_err();
        assert!(e.contains("STARTTLS"), "{e}");
        drop(handle);
    }

    #[test]
    fn the_date_header() {
        assert_eq!(date_header(0), "Thu, 01 Jan 1970 00:00:00 +0000");
        assert_eq!(date_header(1_795_086_545), "Thu, 19 Nov 2026 11:09:05 +0000");
    }
}
