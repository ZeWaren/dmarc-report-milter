use chrono::{DateTime, Utc};
use crate::dmarc_report_model::{AuthResultType, DMARCResultType, DKIMResultType, Feedback, RecordType, SPFResultType};

pub struct DMARCRecordEvaluationResult {
    pub result: bool,
    pub syslog_message: String,
}

/// Check an auth-result-type object and return true if all its policy evaluations are "pass":
fn check_auth_results(auth_results: &AuthResultType) -> bool {

    // Check the SPF fields:
    for spf in &auth_results.spf {
        if !matches!(spf.result,  SPFResultType::Pass) {
            return false;
        }
    }

    // Check the DKIM fields:
    if let Some(dkim_results) = auth_results.dkim.as_ref() {
        for dkim in dkim_results {
            if !matches!(dkim.result, DKIMResultType::Pass) {
                return false;
            }
        }
    }

    // If we couldn't find any fails, we're happy:
    true
}

/// Check a record's policy evaluation and return true if the DMARC verdict holds no failure.
/// The mechanism results in auth_results don't tell whether they were aligned with Header From,
/// so the evaluated results are what decides whether the message passed DMARC:
fn check_policy_evaluated(record: &RecordType) -> bool {
    match &record.row.policy_evaluated {
        Some(policy) => !matches!(policy.dkim, DMARCResultType::Fail)
            && !matches!(policy.spf, DMARCResultType::Fail),
        None => true,
    }
}

/// Write a date range bound to the log. Reports that are accepted by the XML parser always have
/// both bounds, but the milter must never panic while building a log message:
fn format_date_range(bound: Option<DateTime<Utc>>) -> String {
    match bound {
        Some(bound) => bound.to_string(),
        None => "unknown".to_string(),
    }
}

/// Check a DMARC report for failures and prepare a message to write to the log files
pub fn check_dmarc_record(document: &Feedback, record: &RecordType) -> DMARCRecordEvaluationResult {
    let no_failure = check_auth_results(&record.auth_results) && check_policy_evaluated(record);
    let verdict = if no_failure {
        "and doesn't report any failure."
    } else {
        "has failures!."
    };
    let date_range = &document.report_metadata.date_range;

    DMARCRecordEvaluationResult {
        result: no_failure,
        syslog_message: format!("DMARC report from \"{}\" for {}[{}] matched {} messages \
        between {} and {}, {verdict}",
                                document.report_metadata.org_name,
                                document.policy_published.domain, record.row.source_ip,
                                record.row.count,
                                format_date_range(date_range.begin),
                                format_date_range(date_range.end))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::error::Error;
    use serde_xml_rs::from_str;

    #[test]
    fn it_good_dmarc_report() -> Result<(), Box<dyn Error>> {
        let message: String = fs::read_to_string("tests/dmarc_reports/correct_dmarc_report.xml")?;
        let document: Feedback = from_str(message.as_str()).unwrap();
        let result = check_dmarc_record(&document, &document.record[0]);
        assert!(result.result);
        assert_eq!(result.syslog_message, "DMARC report from \"Outlook.com\" for example.com[203.0.113.42] matched 1 messages between 2024-10-10 00:00:00 UTC and 2024-10-11 00:00:00 UTC, and doesn't report any failure.");
        Ok(())
    }

    #[test]
    fn it_failing_dmarc_report() -> Result<(), Box<dyn Error>> {
        let message: String = fs::read_to_string("tests/dmarc_reports/failing_dmarc_report.xml")?;
        let document: Feedback = from_str(message.as_str()).unwrap();
        let result = check_dmarc_record(&document, &document.record[0]);
        assert!(!result.result);
        assert_eq!(result.syslog_message, "DMARC report from \"Outlook.com\" for example.com[203.0.113.51] matched 1 messages between 2024-10-10 00:00:00 UTC and 2024-10-11 00:00:00 UTC, has failures!.");
        Ok(())
    }

    #[test]
    fn it_dmarc_report_without_sp() -> Result<(), Box<dyn Error>> {
        // Some providers (e.g. Yahoo) omit the subdomain policy in <policy_published>.
        // The report must still be parsed and discarded when it reports no failure:
        let message: String = fs::read_to_string("tests/dmarc_reports/report_without_sp.xml")?;
        let document: Feedback = from_str(message.as_str()).unwrap();
        assert!(document.policy_published.sp.is_none());
        let result = check_dmarc_record(&document, &document.record[0]);
        assert!(result.result);
        assert_eq!(result.syslog_message, "DMARC report from \"Example Mail Provider\" for lists.example.net[203.0.113.42] matched 1 messages between 2024-10-10 00:00:00 UTC and 2024-10-11 00:00:00 UTC, and doesn't report any failure.");
        Ok(())
    }

    #[test]
    fn it_dmarc_report_failing_alignment() -> Result<(), Box<dyn Error>> {
        // Both mechanisms authenticated, but the evaluated DKIM result is a failure: the message
        // didn't pass DMARC, so the report must be kept:
        let message: String = fs::read_to_string("tests/dmarc_reports/unaligned_dkim_report.xml")?;
        let document: Feedback = from_str(message.as_str()).unwrap();
        let result = check_dmarc_record(&document, &document.record[0]);
        assert!(!result.result);
        assert_eq!(result.syslog_message, "DMARC report from \"Example Mail Provider\" for lists.example.net[203.0.113.44] matched 1 messages between 2024-10-10 00:00:00 UTC and 2024-10-11 00:00:00 UTC, has failures!.");
        Ok(())
    }

    #[test]
    fn it_dmarc_report_greylisted_spf() -> Result<(), Box<dyn Error>> {
        let message: String = fs::read_to_string("tests/dmarc_reports/greylisted_spf_report.xml")?;
        let document: Feedback = from_str(message.as_str()).unwrap();
        let result = check_dmarc_record(&document, &document.record[0]);
        assert!(!result.result);
        Ok(())
    }

    #[test]
    fn it_dmarc_report_without_spf_auth_results() -> Result<(), Box<dyn Error>> {
        // Not every provider reports an <spf> element in auth_results:
        let message: String = fs::read_to_string("tests/dmarc_reports/dkim_only_auth_report.xml")?;
        let document: Feedback = from_str(message.as_str()).unwrap();
        assert!(document.record[0].auth_results.spf.is_empty());
        let result = check_dmarc_record(&document, &document.record[0]);
        assert!(result.result);
        Ok(())
    }

    #[test]
    fn it_dmarc_report_with_empty_date_range() -> Result<(), Box<dyn Error>> {
        // A report without usable date range bounds cannot be checked: the email must be left
        // alone by the milter, which never sees a document at all:
        let message: String = fs::read_to_string("tests/dmarc_reports/missing_date_range_report.xml")?;
        let result: Result<Feedback, _> = from_str(message.as_str());
        assert!(result.is_err());
        Ok(())
    }

    #[test]
    fn it_read_garbage_bytes() -> Result<(), Box<dyn Error>> {
        // Read some garbage and check that the XML parser returns an error:
        let message: String = fs::read_to_string("tests/dmarc_reports/garbage_string.xml")?;
        let result: Result<Feedback, _> = from_str(message.as_str());
        assert!(result.is_err());
        Ok(())
    }
}
