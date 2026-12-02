//! End-to-end checks of the milter protocol flow, against the real binary.
//!
//! The MTA side of libmilter isn't available here, so these tests play the part of the MTA
//! themselves and speak the milter protocol directly. Commands and replies are defined by
//! libmilter's smfi.h and by Sendmail's Milter specification.

use std::fs;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

/// Keeps the socket paths of the tests apart, as they all run in the same process:
static SOCKET_COUNTER: AtomicU32 = AtomicU32::new(0);

const CONTINUE: u8 = 99;
const DISCARD: u8 = 100;
const ACCEPT: u8 = 97;

struct MilterProcess {
    child: Child,
    socket: PathBuf,
}

impl MilterProcess {
    fn start() -> Self {
        let socket = std::env::temp_dir().join(format!(
            "dmarc-report-milter-test-{}-{}.sock",
            std::process::id(),
            SOCKET_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_file(&socket);

        let child = Command::new(env!("CARGO_BIN_EXE_dmarc-report-milter"))
            .arg("--socket")
            .arg(format!("unix:{}", socket.display()))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("could not start the milter");

        MilterProcess { child, socket }
    }

    fn connect(&self) -> Connection {
        for _ in 0..100 {
            if let Ok(stream) = UnixStream::connect(&self.socket) {
                stream
                    .set_read_timeout(Some(Duration::from_secs(20)))
                    .expect("could not set a read timeout");
                return Connection { stream };
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("the milter never listened on {}", self.socket.display());
    }
}

impl Drop for MilterProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_file(&self.socket);
    }
}

/// A connection to the milter, playing the part of the MTA:
struct Connection {
    stream: UnixStream,
}

impl Connection {
    fn send(&mut self, command: u8, payload: &[u8]) {
        let size = (payload.len() + 1) as u32;
        let mut frame = size.to_be_bytes().to_vec();
        frame.push(command);
        frame.extend_from_slice(payload);
        self.stream.write_all(&frame).expect("could not write a frame");
        self.stream.flush().expect("could not flush the connection");
    }

    fn reply(&mut self) -> u8 {
        let mut length = [0u8; 4];
        self.stream
            .read_exact(&mut length)
            .expect("the milter closed the connection");
        let mut body = vec![0u8; u32::from_be_bytes(length) as usize];
        self.stream
            .read_exact(&mut body)
            .expect("the milter closed the connection");
        body[0]
    }

    /// Send a string made of NUL-terminated parts, the way libmilter expects it:
    fn send_string(&mut self, command: u8, parts: &[&str]) {
        let payload: Vec<u8> = parts
            .iter()
            .flat_map(|part| [part.as_bytes(), b"\0"].concat())
            .collect();
        self.send(command, &payload);
    }

    fn helo(&mut self, domain: &str) -> u8 {
        self.send_string(b'H', &[domain]);
        self.reply()
    }

    fn envelope(&mut self, mail_from: &str, rcpt_to: &str) {
        self.send_string(b'M', &[mail_from]);
        self.reply();
        self.send_string(b'R', &[rcpt_to]);
        self.reply();
    }

    fn header(&mut self, name: &str, value: &str) -> u8 {
        self.send_string(b'L', &[name, value]);
        self.reply()
    }

    /// Send a whole message, headers then body chunks then end-of-message, and return the reply
    /// to the end-of-message command:
    fn message(&mut self, email: &str) -> u8 {
        let (headers, body) = split_email(email);

        for (name, value) in &headers {
            let reply = self.header(name, value);
            assert_ne!(reply, ACCEPT, "the milter must never accept a message");
            assert_eq!(reply, CONTINUE, "unexpected reply to the header {name}");
        }

        self.end_of_headers();

        for chunk in body.as_bytes().chunks(512) {
            self.send(b'B', chunk);
            self.reply();
        }

        self.send(b'E', &0u32.to_be_bytes());
        self.reply()
    }

    fn end_of_headers(&mut self) {
        self.send(b'N', &[]);
        self.reply();
    }

    /// Give up on the message that is currently being sent:
    fn abort(&mut self) {
        self.send(b'A', &0u32.to_be_bytes());
    }
}

/// Split an email into its headers, with the folded ones put back on one line, and its body:
fn split_email(email: &str) -> (Vec<(String, String)>, String) {
    let normalized = email.replace("\r\n", "\n");
    let (header_block, body) = normalized
        .split_once("\n\n")
        .expect("the test email has no body");

    let mut headers: Vec<(String, String)> = Vec::new();
    for line in header_block.lines() {
        if line.is_empty() {
            continue;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            // This is a folded header, its value belongs to the header before it:
            let previous = headers.last_mut().expect("a folded header starts the message");
            previous.1.push(' ');
            previous.1.push_str(line.trim());
            continue;
        }
        let (name, value) = line.split_once(':').expect("the test email has a broken header");
        headers.push((name.trim().to_string(), value.trim().to_string()));
    }

    (headers, body.to_string())
}

/// Read one of the reference emails shipped with the tests:
fn test_email(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/dmarc_emails")
        .join(name);
    fs::read_to_string(path).expect("the test email is missing")
}

#[test]
fn it_discards_a_dmarc_report_then_lets_the_next_message_through() {
    // libmilter keeps the milter context for the whole SMTP connection, so a second message sent
    // on the same connection must not inherit what was collected for the first one. Were it to do
    // so, the plain email below would carry the attachment of the previous message and be
    // discarded along with the report:
    let milter = MilterProcess::start();
    let mut connection = milter.connect();

    assert_eq!(connection.helo("testing.example"), CONTINUE);

    connection.envelope("<noreply@example.org>", "<dmarc-reports@example.net>");
    assert_eq!(
        connection.message(&test_email("report-with-gz.eml")),
        DISCARD,
        "a passing DMARC report should be discarded"
    );

    // This one is examined by the milter, because its subject looks like a DMARC report, but it
    // holds no report at all. It may only be discarded if the previous message's attachment were
    // still attached to the milter context:
    connection.envelope("<postmaster@example.org>", "<dmarc-reports@example.net>");
    assert_eq!(
        connection.message(&test_email("report-subject-without-attachment.eml")),
        CONTINUE,
        "an email without a report must not be discarded because of the message before it"
    );

    connection.envelope("<jambon@example.com>", "<dmarc-reports@example.net>");
    assert_eq!(
        connection.message(&test_email("not-a-dmarc-report.eml")),
        CONTINUE,
        "a plain email must not be affected by the message before it"
    );
}

#[test]
fn it_never_accepts_a_message_it_is_not_interested_in() {
    // An SMFIR_ACCEPT answer stops the other milters of the chain from seeing the message, so
    // this milter may only ever continue or discard:
    let milter = MilterProcess::start();
    let mut connection = milter.connect();

    assert_eq!(connection.helo("testing.example"), CONTINUE);
    connection.envelope("<noreply@example.org>", "<dmarc-reports@example.net>");

    // Reference: https://datatracker.ietf.org/doc/html/rfc7489#section-7.2.1.1
    assert_eq!(
        connection.header("Subject", "This is an email"),
        CONTINUE,
        "a message whose subject isn't a DMARC report subject must be continued, not accepted"
    );
    assert_eq!(
        connection.header(
            "Subject",
            "Report Domain: example.com Submitter: mail.receiver.example Report-ID: <2002.02.15.1>"
        ),
        CONTINUE,
        "a message whose subject looks like a DMARC report must be examined"
    );

    // Neither message is a report, so neither is discarded:
    assert_eq!(
        connection.message(&test_email("not-a-dmarc-report.eml")),
        CONTINUE,
        "a plain email must be left to the rest of the milter chain"
    );
}

#[test]
fn it_forgets_a_message_the_mta_abandoned() {
    // The MTA can give up on a message at any time. Whatever was collected for it must be dropped,
    // otherwise the next message on this connection would be judged with data it never sent:
    let milter = MilterProcess::start();
    let mut connection = milter.connect();

    assert_eq!(connection.helo("testing.example"), CONTINUE);

    let (headers, body) = split_email(&test_email("report-with-gz.eml"));
    connection.envelope("<noreply@example.org>", "<dmarc-reports@example.net>");
    for (name, value) in &headers {
        connection.header(name, value);
    }
    connection.end_of_headers();
    connection.send(b'B', body.as_bytes()[..512].as_ref());
    connection.reply();
    connection.abort();

    connection.envelope("<postmaster@example.org>", "<dmarc-reports@example.net>");
    assert_eq!(
        connection.message(&test_email("report-subject-without-attachment.eml")),
        CONTINUE,
        "an abandoned message must not be carried over to the next one"
    );
}

#[test]
fn it_keeps_a_report_that_has_failures() {
    // A report holding failures must reach the mailbox. Answering SMFIR_ACCEPT would do that, but
    // would also hide the message from the other milters, so the milter continues instead:
    let milter = MilterProcess::start();
    let mut connection = milter.connect();

    assert_eq!(connection.helo("testing.example"), CONTINUE);
    connection.envelope("<noreply-dmarc-support@example.org>", "<postmaster@example.net>");

    let reply = connection.message(&test_email("report-with-failures.eml"));
    assert_ne!(reply, ACCEPT, "the milter must never accept a message");
    assert_ne!(reply, DISCARD, "a report with failures must not be discarded");
    assert_eq!(reply, CONTINUE);
}

#[test]
fn it_discards_a_report_whose_subject_is_encoded() {
    // Outlook sends the subject as RFC 2047 encoded words. A subject gate that only looked at the
    // raw header would take such a report for ordinary mail and let it reach the mailbox:
    let milter = MilterProcess::start();
    let mut connection = milter.connect();

    assert_eq!(connection.helo("testing.example"), CONTINUE);
    connection.envelope("<dmarcreport@microsoft.com>", "<postmaster@example.net>");

    assert_eq!(
        connection.message(&test_email("multipart-report-with-html.eml")),
        DISCARD,
        "a report with an encoded subject should still be discarded"
    );
}
