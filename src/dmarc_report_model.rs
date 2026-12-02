use serde::de::IntoDeserializer;
use serde::{Deserialize, Deserializer, Serialize};
use chrono::{DateTime, Utc};
use chrono::serde::ts_seconds_option;

/// Deserializes a unit-only enum from the plain text of an XML element, which serde-xml-rs 0.8
/// otherwise hands to the enum as a map keyed `#text`:
fn text_element<'de, T, D>(deserializer: D) -> Result<T, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    let text = String::deserialize(deserializer)?;
    T::deserialize(text.as_str().into_deserializer())
}

/// Same as `text_element`, for an enum whose element may be missing from the document:
fn optional_text_element<'de, T, D>(deserializer: D) -> Result<Option<T>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    let text = String::deserialize(deserializer)?;
    T::deserialize(text.as_str().into_deserializer()).map(Some)
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename = "DateRangeType")]
pub struct DateRangeType {
    #[serde(with = "ts_seconds_option")]
    pub begin: Option<DateTime<Utc>>,
    #[serde(with = "ts_seconds_option")]
    pub end: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename = "ReportMetadataType")]
pub struct ReportMetadataType {
    pub org_name: String,
    pub email: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extra_contact_info: Option<String>,
    pub report_id: String,
    pub date_range: DateRangeType,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Vec<String>>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AlignmentType {
    R,
    S,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DispositionType {
    None,
    Quarantine,
    Reject,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename = "PolicyPublishedType")]
pub struct PolicyPublishedType {
    pub domain: String,
    #[serde(deserialize_with = "text_element")]
    pub adkim: AlignmentType,
    #[serde(deserialize_with = "text_element")]
    pub aspf: AlignmentType,
    #[serde(deserialize_with = "text_element")]
    pub p: DispositionType,
    #[serde(default, deserialize_with = "optional_text_element", skip_serializing_if = "Option::is_none")]
    pub sp: Option<DispositionType>,
    pub pct: i64,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DMARCResultType {
    Pass,
    Fail,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PolicyOverrideType {
    Forwarded,
    SampledOut,
    TrustedForwarder,
    MailingList,
    LocalPolicy,
    Other,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename = "PolicyOverrideReason")]
pub struct PolicyOverrideReason {
    #[serde(deserialize_with = "text_element")]
    pub r#type: PolicyOverrideType,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename = "PolicyEvaluatedType")]
pub struct PolicyEvaluatedType {
    #[serde(deserialize_with = "text_element")]
    pub disposition: DispositionType,
    #[serde(deserialize_with = "text_element")]
    pub dkim: DMARCResultType,
    #[serde(deserialize_with = "text_element")]
    pub spf: DMARCResultType,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<Vec<PolicyOverrideReason>>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename = "RowType")]
pub struct RowType {
    pub source_ip: String,
    pub count: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub policy_evaluated: Option<PolicyEvaluatedType>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename = "IdentifierType")]
pub struct IdentifierType {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub envelope_to: Option<String>,
    pub header_from: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DKIMResultType {
    None,
    Pass,
    Fail,
    Policy,
    Neutral,
    TempError,
    PermError,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename = "DKIMAuthResultType")]
pub struct DKIMAuthResultType {
    pub domain: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selector: Option<String>,
    #[serde(deserialize_with = "text_element")]
    pub result: DKIMResultType,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub human_result: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SPFResultType {
    None,
    Neutral,
    Pass,
    Fail,
    SoftFail,
    Greylist,
    TempError,
    PermError,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename = "SPFAuthResultType")]
pub struct SPFAuthResultType {
    pub domain: String,
    #[serde(deserialize_with = "text_element")]
    pub result: SPFResultType,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename = "AuthResultType")]
pub struct AuthResultType {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dkim: Option<Vec<DKIMAuthResultType>>,
    #[serde(default)]
    pub spf: Vec<SPFAuthResultType>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename = "RecordType")]
pub struct RecordType {
    pub row: RowType,
    pub identifiers: IdentifierType,
    pub auth_results: AuthResultType,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename = "feedback")]
pub struct Feedback {
    pub report_metadata: ReportMetadataType,
    pub policy_published: PolicyPublishedType,
    pub record: Vec<RecordType>,
}
