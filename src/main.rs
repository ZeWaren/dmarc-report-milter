use std::process;
use std::sync::{LazyLock, Mutex, OnceLock};
use clap::Parser;
use mail_parser::MessageParser;
use milter::{on_body, on_eoh, on_eom, on_header, Context, Milter, Status};
use regex::Regex;
use serde_xml_rs::from_str;
use crate::dmarc_email_parser::extract_reports_from_email;
use crate::dmarc_report_model::Feedback;
use crate::dmarc_report_process::check_dmarc_record;
extern crate syslog;
use syslog::{Facility, Formatter3164};

mod dmarc_report_model;
mod dmarc_report_process;
mod dmarc_email_parser;

/// Reference: https://datatracker.ietf.org/doc/html/rfc7489#section-7.2.1.1
static SUBJECT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^Report Domain: .+ Submitter: .+ Report-ID: .+$").unwrap());

#[derive(Parser, Debug)]
#[command(version, about, long_about = None)]
/// A milter that discards passing DMARC reports
struct Args {
    /// Socket specification for the milter to listen to.
    ///
    /// inet:port@host – an IPv4 socket OR
    /// inet6:port@host – an IPv6 socket where port is a numeric port, and host can be either a hostname or an IP address  OR
    /// {unix|local}:path – a UNIX domain socket at an absolute file system path
    #[arg(short, long, default_value = "inet:3000@localhost")]
    socket: String,
}

/// Stores the data sent part by part by the milter:
#[derive(Default)]
struct EmailBuffer {
    headers: String,
    body: Vec<u8>,
    /// Set once the message looks like it could carry a DMARC report. Until that is settled, the
    /// body isn't worth collecting, and a message that never qualifies is left untouched: it is
    /// never answered SMFIR_ACCEPT, because that would hide it from the other milters:
    report_candidate: bool,
}

/// Content types that can carry a DMARC report attachment. Ordinary mail doesn't mention any of
/// them, which lets us drop a message without collecting its body:
const REPORT_CONTENT_HINTS: [&str; 5] = [
    "multipart/",
    "application/gzip",
    "application/x-gzip",
    "application/zip",
    "application/octet-stream",
];

fn main() {

    let args = Args::parse();

    Milter::new(args.socket.as_str())
        .name("dmarc-report-milter")
        .on_header(header_callback)
        .on_eoh(eoh_callback)
        .on_body(body_callback)
        .on_eom(eom_callback)
        .on_abort(abort_callback)
        .on_close(close_callback)
        .run()
        .expect("milter execution failed");
}

#[on_header(header_callback)]
fn handle_header(mut context: Context<EmailBuffer>, header: &str, value: &str) -> milter::Result<Status> {

    if context.data.borrow().is_none() {
        context.data.replace(EmailBuffer::default())?;
    }

    if let Some(email_buffer) = context.data.borrow_mut() {
        // Append the current header to the list of headers:
        email_buffer.headers.push_str(header);
        email_buffer.headers.push_str(": ");
        email_buffer.headers.push_str(value);
        email_buffer.headers.push_str("\r\n");

        if header.eq_ignore_ascii_case("subject") && is_a_report_subject(value) {
            email_buffer.report_candidate = true;
        }
    }

    Ok(Status::Continue)
}

/// Check a subject against the format described in
/// https://datatracker.ietf.org/doc/html/rfc7489#section-7.2.1.1. Providers send it as RFC 2047
/// encoded words (Outlook does), which the regex can't see through, so let the email parser
/// decode it. A subject that cannot be judged keeps the message under examination:
fn is_a_report_subject(value: &str) -> bool {
    if SUBJECT_RE.is_match(value) {
        return true;
    }

    if !value.contains("=?") {
        return false;
    }

    let email = format!("Subject: {value}\r\n\r\n");
    match MessageParser::default().parse(email.as_str()) {
        Some(message) => message
            .subject()
            .is_some_and(|subject| SUBJECT_RE.is_match(subject)),
        None => true,
    }
}

#[on_eoh(eoh_callback)]
fn handle_eoh(mut context: Context<EmailBuffer>) -> milter::Result<Status> {

    if let Some(email_buffer) = context.data.borrow_mut() {
        if !email_buffer.report_candidate {
            email_buffer.report_candidate = announces_an_attachment(&email_buffer.headers);
        }
        if !email_buffer.report_candidate {
            // Nothing in the headers suggests a report: forget the headers, and don't collect a
            // single byte of the body:
            email_buffer.headers.clear();
        }
    }

    Ok(Status::Continue)
}

/// Check the headers of a message for a content type that could hold a report attachment:
fn announces_an_attachment(headers: &str) -> bool {
    let headers = headers.to_ascii_lowercase();
    REPORT_CONTENT_HINTS
        .iter()
        .any(|hint| headers.contains(hint))
}

#[on_body(body_callback)]
fn handle_body(mut context: Context<EmailBuffer>, content_chunk: &[u8]) -> milter::Result<Status> {

    // Only a message that could carry a report is worth collecting:
    if let Some(email_buffer) = context.data.borrow_mut() {
        if email_buffer.report_candidate {
            email_buffer.body.extend_from_slice(content_chunk);
        }
    }

    Ok(Status::Continue)
}

#[on_eom(eom_callback)]
fn handle_eom(mut context: Context<EmailBuffer>) -> milter::Result<Status> {

    // The message is over: take the data out of the context, so that it is freed and so that the
    // next message on this connection starts from a clean state. Every other path that ends the
    // message (abort, close) does the same:
    let Some(mail_data) = context.data.take()? else {
        // We never received any data for this message => let the email continue:
        return Ok(Status::Continue);
    };

    if !mail_data.report_candidate {
        // This message isn't a DMARC report: hand it over to the rest of the milter chain without
        // saying a word about it in the mail log:
        return Ok(Status::Continue);
    }

    // Parse the data we received previously into a string:
    let mail_string = format!("{}\r\n\r\n{}", mail_data.headers, String::from_utf8_lossy(&mail_data.body));

    // Extract the reports from the mail body:
    let reports = match extract_reports_from_email(mail_string.as_str()) {
        Ok(reports) => reports,
        Err(error) => {
            // Something went wrong => let the email continue:
            write_to_syslog_warning(format!("Could not extract reports from email: {error}"));
            return Ok(Status::Continue);
        }
    };

    // Parse and check the reports:
    if reports.is_empty() {
        // No reports in the email => let the email continue:
        write_to_syslog("DMARC report email doesn't contain any reports".to_string());
        return Ok(Status::Continue);
    }
    for report in reports {
        // Parse the XML:
        let document = match from_str::<Feedback>(report.as_str()) {
            Ok(document) => document,
            Err(error) => {
                // Something went wrong => let the email continue:
                write_to_syslog_warning(format!("Could not parse DMARC XML: {error}"));
                return Ok(Status::Continue);
            }
        };

        // Parse and check the records in the report:
        if document.record.is_empty() {
            // No record in the email => let the email continue:
            return Ok(Status::Continue);
        }
        for record in &document.record {
            let record_result = check_dmarc_record(&document, record);
            if !record_result.result {
                // The report has failures => keep the email. We must not answer SMFIR_ACCEPT,
                // which would skip the other milters, so we continue and let the mail through:
                write_to_syslog_warning(record_result.syslog_message);
                return Ok(Status::Continue);
            }
            write_to_syslog(record_result.syslog_message);
        }
    }

    // We didn't meet any failure into any of the reports, we can discard the email.
    Ok(Status::Discard)
}

#[milter::on_abort(abort_callback)]
fn handle_abort(mut context: Context<EmailBuffer>) -> milter::Result<Status> {
    // This message won't reach the end: free the data we collected for it:
    let _ = context.data.take();
    Ok(Status::Continue)
}

#[milter::on_close(close_callback)]
fn handle_close(mut context: Context<EmailBuffer>) -> milter::Result<Status> {
    // The connection is gone: free anything that is still attached to it:
    let _ = context.data.take();
    Ok(Status::Continue)
}

type MailLog = syslog::Logger<syslog::LoggerBackend, Formatter3164>;

/// The mail log connection, opened once and reused for every message:
fn mail_log() -> &'static Mutex<Option<MailLog>> {
    static LOG: OnceLock<Mutex<Option<MailLog>>> = OnceLock::new();

    LOG.get_or_init(|| {
        let formatter = Formatter3164 {
            facility: Facility::LOG_MAIL,
            hostname: None,
            process: "dmarc-report-milter".into(),
            pid: process::id(),
        };

        Mutex::new(syslog::unix(formatter).ok())
    })
}

/// Write a string to the mail log at the given severity. A syslog that cannot be reached must
/// never take the milter down, so write errors are ignored:
fn write_to_mail_log(message: String, severity: fn(&mut MailLog, String) -> syslog::Result<()>) {
    let log = mail_log();
    let mut guard = log.lock().unwrap_or_else(|poisoned| poisoned.into_inner());

    if let Some(logger) = guard.as_mut() {
        let _ = severity(logger, message);
    }
}

/// Write an informational string to the mail log through syslog
fn write_to_syslog(message: String) {
    write_to_mail_log(message, |logger, message| logger.info(message));
}

/// Write a string worth looking at to the mail log through syslog
fn write_to_syslog_warning(message: String) {
    write_to_mail_log(message, |logger, message| logger.warning(message));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_recognizes_a_report_subject() {
        assert!(is_a_report_subject(
            "Report Domain: example.com Submitter: google.com Report-ID: 16441118468373874675"
        ));
    }

    #[test]
    fn it_recognizes_a_report_subject_sent_as_encoded_words() {
        // This is the subject Outlook sends:
        assert!(is_a_report_subject("=?utf-8?B?UmVwb3J0IERvbWFpbjogbWFydGluLmV1IFN1Ym1pdHRlcjogcHJvdGVjdGlvbi5vdXRsb29rLmNvbSBSZXBvcnQtSUQ6IDVmYjQzNDNmZjI2ZjQ4YjM4YTYzNDFhNjZlZDczMjk3?="));
    }

    #[test]
    fn it_does_not_recognize_an_ordinary_subject() {
        assert!(!is_a_report_subject("This is an email"));
        assert!(!is_a_report_subject("Report Domain: example.com"));
    }

    #[test]
    fn it_notices_the_content_types_that_can_hold_a_report() {
        assert!(announces_an_attachment("Content-Type: multipart/mixed; boundary=\"x\"\r\n"));
        assert!(announces_an_attachment("Content-Type: application/gzip;\r\n\tname=\"x.xml.gz\"\r\n"));
        assert!(!announces_an_attachment("Content-Type: text/plain; charset=\"utf-8\"\r\n"));
    }
}
