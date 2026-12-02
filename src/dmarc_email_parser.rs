use std::borrow::Cow;
use std::io::{Cursor, Read, Seek};
use std::path::Path;
use std::sync::LazyLock;
use flate2::read::GzDecoder;
use mail_parser::{MessageParser, MessageRef};
use regex::Regex;
use zip::ZipArchive;

// Check the format of DMARC report attachments
// Example: protection.example.net.com!example.com!1728518400!1728604800.xml.gz
static REPORT_FILENAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[^!]+![^!]+!\d+!\d+\.(xml.gz|zip)$").unwrap());

/// Read an email file and extract its DMARC reports as a vector of strings
pub fn extract_reports_from_email(email_body: &str) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    // Parse the email:
    let message = match MessageParser::default().parse(email_body) {
        Some(message) => message,
        None => return Err("the email couldn't be parsed".into()),
    };

    // Extract the attachments from the email:
    let mut attachments = Vec::new();
    extract_attachments(message.root(), &mut attachments, 0);

    // Loop over all the attachments:
    let mut dmarc_reports = Vec::new();
    for (filename, attachment) in attachments {

        // Extract the extension of the file:
        let path = Path::new(&filename);
        let extension = path.extension().and_then(std::ffi::OsStr::to_str);

        // Decompress the file:
        match extension {
            Some("gz") => {
                let mut d = GzDecoder::new(attachment.as_ref());
                let mut s = String::new();
                if let Err(error) = d.read_to_string(&mut s) {
                    return Err(format!("the attachment '{filename}' couldn't be unzipped: {error}").into());
                }
                dmarc_reports.extend([s]);
            }
            Some("zip") => {
                let cu = Cursor::new(attachment.as_ref());
                let s = read_zip_file(cu, &filename)?;
                dmarc_reports.extend(s);
            }
            _ => {}
        }
    }

    Ok(dmarc_reports)
}

/// Nested message parts deeper than this are ignored: a MIME structure nested that deeply is a
/// symptom of a crafted message, and recursing further risks overflowing the stack:
const MAX_ATTACHMENT_DEPTH: usize = 10;

/// Extract the DMARC attachments from an email
fn extract_attachments<'a>(message: MessageRef<'a>, attachments: &mut Vec<(String, Cow<'a, [u8]>)>, depth: usize) {
    if depth >= MAX_ATTACHMENT_DEPTH {
        return;
    }
    for attachment in message.attachments() {
        if !attachment.is_message() {
            let filename = attachment.attachment_name().unwrap_or("Untitled").to_string();
            if !REPORT_FILENAME.is_match(filename.as_str()) {
                // The filename doesn't match our expect format, let's ignore it:
                continue;
            }
            attachments.push((filename, attachment.decoded()));
        } else if let Some(nested) = attachment.nested() {
            // This part of the message is a group of message, let's recurse:
            extract_attachments(nested, attachments, depth + 1);
        }
    }
}

/// Return the files contained in a zip file
fn read_zip_file(file_content: impl Read + Seek, filename: &str) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let mut zip = match ZipArchive::new(file_content) {
        Ok(zip) => zip,
        Err(error) => return Err(format!("the attachment '{filename}' isn't a readable zip file: {error}").into()),
    };
    let mut results: Vec<String> = Vec::new();

    // Iterate over all the files in the archive
    for i in 0..zip.len() {
        let mut file = zip.by_index(i)?;

        // Check if the file is not a directory
        if file.is_file() {
            // Read file content as a string
            let mut content = String::new();
            file.read_to_string(&mut content)?;
            results.push(content);
        }
    }

    Ok(results)
}

#[cfg(test)]
mod tests {
    use std::error::Error;
    use std::fs;
    use crate::dmarc_email_parser;

    #[test]
    fn it_parse_email_with_zip() -> Result<(), Box<dyn Error>> {
        let reference_report: String = fs::read_to_string("tests/dmarc_emails/google.com!example.net!1728777600!1728863999.xml")?;
        let reports = dmarc_email_parser::extract_reports_from_email(fs::read_to_string("tests/dmarc_emails/report-with-zip.eml")?.as_str())?;
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0], reference_report);
        Ok(())
    }

    #[test]
    fn it_parse_email_with_gzip() -> Result<(), Box<dyn Error>> {
        let reference_report: String = fs::read_to_string("tests/dmarc_emails/google.com!example.net!1728777600!1728863999.xml")?;
        let reports = dmarc_email_parser::extract_reports_from_email(fs::read_to_string("tests/dmarc_emails/report-with-gz.eml")?.as_str())?;
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0], reference_report);
        Ok(())
    }

    #[test]
    fn it_parse_unrelated_email() -> Result<(), Box<dyn Error>> {
        let reports = dmarc_email_parser::extract_reports_from_email(fs::read_to_string("tests/dmarc_emails/not-a-dmarc-report.eml")?.as_str())?;
        assert_eq!(reports.len(), 0);
        Ok(())
    }

    #[test]
    fn it_parse_email_with_unreadable_zip() -> Result<(), Box<dyn Error>> {
        // This email has a zip attachment that cannot be read:
        let result = dmarc_email_parser::extract_reports_from_email(fs::read_to_string("tests/dmarc_emails/report-with-unreadable-zip.eml")?.as_str());
        assert!(result.is_err());
        Ok(())
    }

    #[test]
    fn it_parse_email_with_corrupt_gzip() -> Result<(), Box<dyn Error>> {
        // The attachment is named like a DMARC report but its content isn't gzip. This must be
        // reported as an error, the milter isn't allowed to panic on attacker controlled data:
        let email = fs::read_to_string("tests/dmarc_emails/report-with-corrupt-gzip.eml")?;
        let result = dmarc_email_parser::extract_reports_from_email(email.as_str());
        assert!(result.is_err());
        Ok(())
    }

    #[test]
    fn it_parse_email_with_non_utf8_gzip() -> Result<(), Box<dyn Error>> {
        let email = fs::read_to_string("tests/dmarc_emails/report-with-non-utf8-gzip.eml")?;
        let result = dmarc_email_parser::extract_reports_from_email(email.as_str());
        assert!(result.is_err());
        Ok(())
    }

    #[test]
    fn it_parse_unparsable_email() {
        let result = dmarc_email_parser::extract_reports_from_email("");
        assert!(result.is_err());
    }

    #[test]
    fn it_parse_unreadable_email() -> Result<(), Box<dyn Error>> {
        // The milter hands the MIME parser a lossy copy of the message:
        let email = fs::read("tests/dmarc_emails/unreadable-email.eml")?;
        let reports = dmarc_email_parser::extract_reports_from_email(String::from_utf8_lossy(&email).as_ref())?;
        assert_eq!(reports.len(), 0);
        Ok(())
    }
}
