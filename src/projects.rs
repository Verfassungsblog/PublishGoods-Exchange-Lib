use std::cmp::Ordering;
use std::collections::HashMap;
use bincode::{Decode, Encode};
use chrono::{Datelike, Month, NaiveDate, NaiveDateTime, Timelike};
use language::Language;
use serde::{Deserialize, Serialize};
use serde_json::value::Value;
use crate::deprecated::projects::data_storage::{BiographyV1, OldLanguage};

/// Struct holds all project-level settings
#[derive(Deserialize, Serialize, Debug, Encode, Decode, Clone, PartialEq, Default)]
pub struct ProjectSettingsV5 {
    pub toc_enabled: bool,
    pub csl_style: Option<String>,
    pub csl_language_code: Option<String>,
    pub metadata_page_additional_html: Option<String>,
    pub cover_image_path: Option<String>,
    pub backcover_image_path: Option<String>,
    pub add_soft_hyphens: bool,
}

/// `metadata_page_additional_html` has no backing column in `projects` and always round-trips
/// as `None`; `toc_enabled`/`add_soft_hyphens` are nullable columns that default to `false`.
#[cfg(feature = "sqlx")]
impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for ProjectSettingsV5 {
    fn from_row(row: &'r sqlx::postgres::PgRow) -> sqlx::Result<Self> {
        use sqlx::Row;
        Ok(ProjectSettingsV5 {
            toc_enabled: row.try_get::<Option<bool>, _>("toc_enabled")?.unwrap_or(false),
            csl_style: row.try_get("csl_style")?,
            csl_language_code: row.try_get("csl_language_code")?,
            metadata_page_additional_html: None,
            cover_image_path: row.try_get("cover_image_path")?,
            backcover_image_path: row.try_get("backcover_image_path")?,
            add_soft_hyphens: row.try_get::<Option<bool>, _>("add_soft_hyphens")?.unwrap_or(false),
        })
    }
}

pub type Biography = BiographyV2;

/// Struct holds a biography in a specified language for a person
#[derive(Deserialize, Serialize, Debug, Encode, Decode, Clone, PartialEq)]
pub struct BiographyV2 {
    pub content: String,
    #[bincode(with_serde)]
    pub lang: Option<language::Language>,
}

/// `content`/`language` are the `biographies` table's only columns; `language` is stored as a
/// non-null tag and parsed back into `Option<Language>` (an unrecognized tag round-trips as
/// `None`, same lossiness the manual mapping this replaces already had).
#[cfg(feature = "sqlx")]
impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for BiographyV2 {
    fn from_row(row: &'r sqlx::postgres::PgRow) -> sqlx::Result<Self> {
        use sqlx::Row;
        let language: String = row.try_get("language")?;
        Ok(BiographyV2 {
            content: row.try_get("content")?,
            lang: language::Language::from_tag(&language),
        })
    }
}

pub type Person = PersonV3;

/// Struct holds all data for a person (e.g. author or editor).
///
/// Superseded by [`PersonV3`]; kept because old `data.*.bincode` files (the legacy
/// storage migration) still contain this layout.
#[derive(Deserialize, Serialize, Debug, Encode, Decode, Clone, PartialEq)]
pub struct PersonV2 {
    #[bincode(with_serde)]
    pub id: Option<uuid::Uuid>,
    pub first_names: Option<String>,
    pub last_names: String,
    pub orcid: Option<Identifier>,
    pub gnd: Option<Identifier>,
    pub bios: Option<Vec<Biography>>,
    pub ror: Option<Identifier>,
}

/// Who a [`PersonV3`] belongs to: a team's shared person library, or a single project.
///
/// Only persons stored in the `persons` table have a scope. Free-text names
/// ([`PersonOrString::NameString`]) are always project-local and have no scope.
#[derive(Deserialize, Serialize, Debug, Encode, Decode, Clone, Copy, PartialEq, Eq)]
pub enum PersonScope {
    Team(#[bincode(with_serde)] uuid::Uuid),
    Project(#[bincode(with_serde)] uuid::Uuid),
}

/// Struct holds all data for a person (e.g. author or editor)
#[derive(Deserialize, Serialize, Debug, Encode, Decode, Clone, PartialEq)]
pub struct PersonV3 {
    #[bincode(with_serde)]
    pub id: Option<uuid::Uuid>,
    pub first_names: Option<String>,
    pub last_names: String,
    pub orcid: Option<Identifier>,
    pub gnd: Option<Identifier>,
    pub bios: Option<Vec<Biography>>,
    pub ror: Option<Identifier>,
    /// `None` when unspecified (e.g. converted from an older version). Required when
    /// creating a person; ignored on updates, since a person's scope only changes by promotion.
    #[serde(default)]
    pub scope: Option<PersonScope>,
}

/// Drops the scope, for the wire format ([`PersonOrString`]) that predates it.
impl From<PersonV3> for PersonV2 {
    fn from(person: PersonV3) -> Self {
        Self {
            id: person.id,
            first_names: person.first_names,
            last_names: person.last_names,
            orcid: person.orcid,
            gnd: person.gnd,
            bios: person.bios,
            ror: person.ror,
        }
    }
}

impl From<PersonV2> for PersonV3 {
    fn from(person: PersonV2) -> Self {
        Self {
            id: person.id,
            first_names: person.first_names,
            last_names: person.last_names,
            orcid: person.orcid,
            gnd: person.gnd,
            bios: person.bios,
            ror: person.ror,
            scope: None,
        }
    }
}

/// The `persons` table only stores each identifier's `.value` (its `id`/`name` are
/// regenerated on every load, same lossiness the manual mapping this replaces already had),
/// and `bios` lives in a separate `biographies` table joined per-row — always `None` here;
/// callers that need biographies fetch them separately and fill the field in afterward.
/// The scope is derived from the `owner_team_id` / `project_id` columns (exactly one is set).
#[cfg(feature = "sqlx")]
impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for PersonV3 {
    fn from_row(row: &'r sqlx::postgres::PgRow) -> sqlx::Result<Self> {
        use sqlx::Row;
        let orcid: Option<String> = row.try_get("orcid")?;
        let gnd: Option<String> = row.try_get("gnd")?;
        let ror: Option<String> = row.try_get("ror")?;
        let owner_team_id: Option<uuid::Uuid> = row.try_get("owner_team_id")?;
        let project_id: Option<uuid::Uuid> = row.try_get("project_id")?;
        let scope = match (owner_team_id, project_id) {
            (Some(team_id), None) => PersonScope::Team(team_id),
            (None, Some(project_id)) => PersonScope::Project(project_id),
            _ => {
                return Err(sqlx::Error::Decode(
                    "person must have exactly one of owner_team_id and project_id".into(),
                ));
            }
        };
        Ok(PersonV3 {
            id: Some(row.try_get("id")?),
            first_names: row.try_get("first_names")?,
            last_names: row.try_get("last_names")?,
            orcid: orcid.map(|value| Identifier::new(IdentifierType::ORCID, value, None)),
            gnd: gnd.map(|value| Identifier::new(IdentifierType::GND, value, None)),
            ror: ror.map(|value| Identifier::new(IdentifierType::ROR, value, None)),
            bios: None,
            scope: Some(scope),
        })
    }
}

/// Represents an identifier (e.g. DOI, ISBN, ISSN, URL, URN, ORCID, ROR, ...)
#[derive(Deserialize, Serialize, Debug, Encode, Decode, Clone, PartialEq)]
pub struct Identifier{
    #[bincode(with_serde)]
    pub id: Option<uuid::Uuid>,
    pub name: String,
    pub value: String,
    pub identifier_type: IdentifierType,
}

impl Identifier{
    /// Create new identifier
    ///
    /// Arguments
    /// * `identifier_type` - Type of identifier as [`IdentifierType`]
    /// * `value` - Value of identifier as [`String`]
    /// * `name` - Name of identifier as [`Option<String>`] - optional
    ///     if not given, the name of the identifier type is used
    ///
    /// Returns
    /// * `Identifier` - New identifier
    pub fn new(identifier_type: IdentifierType, value: String, name: Option<String>) -> Self{
        // If no name is given, use the name of the identifier type
        let name = match name{
            Some(name) => name,
            None => match &identifier_type{
                IdentifierType::DOI => "DOI".to_string(),
                IdentifierType::ISBN => "ISBN".to_string(),
                IdentifierType::ISSN => "ISSN".to_string(),
                IdentifierType::URL => "URL".to_string(),
                IdentifierType::URN => "URN".to_string(),
                IdentifierType::ORCID => "ORCID".to_string(),
                IdentifierType::ROR => "ROR".to_string(),
                IdentifierType::GND => "GND".to_string(),
                IdentifierType::Other(other) => other.clone(),
            },
        };
        Self{
            id: Some(uuid::Uuid::new_v4()),
            name,
            value,
            identifier_type,
        }
    }
}

#[derive(Deserialize, Serialize, Debug, Encode, Decode, Clone, PartialEq)]
pub enum IdentifierType{
    DOI,
    ISBN,
    ISSN,
    URL,
    URN,
    ORCID,
    ROR,
    GND,
    Other(String),
}

/// A map of arbitrary JSON values that can be sent over bincode.
///
/// bincode isn't self-describing, but [`Value`]'s `Deserialize` impl needs `deserialize_any`, so
/// `#[bincode(with_serde)]` on a `HashMap<String, Value>` fails with `Serde(AnyNotSupported)`
/// when decoding a non-empty map. This wrapper encodes every value as a JSON string instead.
/// For serde it is transparent, so JSON output is identical to a plain `HashMap<String, Value>`.
///
/// An empty map encodes to the same bytes as an empty `HashMap`.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(transparent)]
pub struct JsonMap(pub HashMap<String, Value>);

impl Encode for JsonMap {
    fn encode<E: bincode::enc::Encoder>(&self, encoder: &mut E) -> Result<(), bincode::error::EncodeError> {
        let mut entries = HashMap::with_capacity(self.0.len());
        for (key, value) in &self.0 {
            let json = serde_json::to_string(value)
                .map_err(|e| bincode::error::EncodeError::OtherString(e.to_string()))?;
            entries.insert(key, json);
        }
        entries.encode(encoder)
    }
}

impl<Context> Decode<Context> for JsonMap {
    fn decode<D: bincode::de::Decoder<Context = Context>>(decoder: &mut D) -> Result<Self, bincode::error::DecodeError> {
        let entries = HashMap::<String, String>::decode(decoder)?;
        let mut map = HashMap::with_capacity(entries.len());
        for (key, json) in entries {
            let value = serde_json::from_str(&json)
                .map_err(|e| bincode::error::DecodeError::OtherString(e.to_string()))?;
            map.insert(key, value);
        }
        Ok(JsonMap(map))
    }
}

impl<'de, Context> bincode::BorrowDecode<'de, Context> for JsonMap {
    fn borrow_decode<D: bincode::de::BorrowDecoder<'de, Context = Context>>(decoder: &mut D) -> Result<Self, bincode::error::DecodeError> {
        <Self as Decode<Context>>::decode(decoder)
    }
}

impl std::ops::Deref for JsonMap {
    type Target = HashMap<String, Value>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for JsonMap {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl From<HashMap<String, Value>> for JsonMap {
    fn from(map: HashMap<String, Value>) -> Self {
        JsonMap(map)
    }
}

impl From<JsonMap> for HashMap<String, Value> {
    fn from(map: JsonMap) -> Self {
        map.0
    }
}

#[derive(Serialize, Deserialize, Encode, Decode)]
pub struct PreparedProject{
    pub metadata: PreparedMetadata,
    pub settings: Option<ProjectSettingsV5>,
    pub sections: Vec<PreparedSection>,
}

#[derive(Serialize, Deserialize, Encode, Decode)]
pub struct PreparedMetadata{
    /// Book Title
    pub title: String,
    /// Subtitle of the book
    pub subtitle: Option<String>,
    /// List of authors of the book
    pub authors: Vec<PersonOrString>,
    /// List of editors
    pub editors: Vec<PersonOrString>,
    /// URL to a web version of the book or reference
    pub web_url: Option<String>,
    /// List of identifiers of the book (e.g. ISBNs)
    pub identifiers: Option<Vec<Identifier>>,
    /// Date of publication
    pub published: Option<DetailedDate>,
    /// Languages of the book
    #[bincode(with_serde)]
    pub languages: Option<Vec<Language>>,
    /// Number of pages of the book (should be automatically calculated)
    pub number_of_pages: Option<u32>,
    /// Short abstract of the book
    pub short_abstract: Option<String>,
    /// Long abstract of the book
    pub long_abstract: Option<String>,
    /// Keywords of the book
    pub keywords: Option<Vec<Keyword>>,
    /// Dewey Decimal Classification (DDC) classes (subject groups)
    pub ddc: Option<String>,
    /// License of the book
    pub license: Option<PreparedLicense>,
    /// Series the book belongs to
    pub series: Option<String>,
    /// Volume of the book in the series
    pub volume: Option<String>,
    /// Edition of the book
    pub edition: Option<String>,
    /// Publisher of the book
    pub publisher: Option<String>,
    /// Optional custom fields as JSON
    pub custom_fields: JsonMap,
}

#[derive(Serialize, Deserialize, Encode, Decode, Debug, Clone)]
pub struct DetailedDate{
    pub year: u32,
    pub month: Option<u32>,
    pub month_leading_zero: Option<String>,
    pub month_name: Option<MonthName>,
    pub day: Option<u32>,
    pub day_leading_zero: Option<String>,
    pub day_weekday: Option<WeekdayName>,
}

#[derive(Serialize, Deserialize, Encode, Decode, Debug, Clone)]
pub struct MonthName{
    pub january: bool,
    pub february: bool,
    pub march: bool,
    pub april: bool,
    pub may: bool,
    pub june: bool,
    pub july: bool,
    pub august: bool,
    pub september: bool,
    pub october: bool,
    pub november: bool,
    pub december: bool,
}

impl From<u32> for MonthName{
    fn from(value: u32) -> Self {
        let mut res = MonthName{
            january: false,
            february: false,
            march: false,
            april: false,
            may: false,
            june: false,
            july: false,
            august: false,
            september: false,
            october: false,
            november: false,
            december: false,
        };
        match value{
            1 => res.january = true,
            2 => res.february = true,
            3 => res.march = true,
            4 => res.april = true,
            5 => res.may = true,
            6 => res.june = true,
            7 => res.july = true,
            8 => res.august = true,
            9 => res.september = true,
            10 => res.october = true,
            11 => res.november = true,
            12 => res.december = true,
            _ => (),
        }
        res
    }
}

#[derive(Serialize, Deserialize, Encode, Decode, Debug, Clone)]
pub struct WeekdayName{
    pub monday: bool,
    pub tuesday: bool,
    pub wednesday: bool,
    pub thursday: bool,
    pub friday: bool,
    pub saturday: bool,
    pub sunday: bool,
}

impl From<chrono::Weekday> for WeekdayName{
    fn from(value: chrono::Weekday) -> Self {
        let mut res = WeekdayName{
            monday: false,
            tuesday: false,
            wednesday: false,
            thursday: false,
            friday: false,
            saturday: false,
            sunday: false,
        };
        match value{
            chrono::Weekday::Mon => res.monday = true,
            chrono::Weekday::Tue => res.tuesday = true,
            chrono::Weekday::Wed => res.wednesday = true,
            chrono::Weekday::Thu => res.thursday = true,
            chrono::Weekday::Fri => res.friday = true,
            chrono::Weekday::Sat => res.saturday = true,
            chrono::Weekday::Sun => res.sunday = true,
        }
        res
    }
}

impl From<chrono::NaiveDate> for DetailedDate{
    fn from(value: NaiveDate) -> Self {

        DetailedDate{
            year: value.year() as u32,
            month: Some(value.month() as u32),
            month_leading_zero: Some(add_leading_zero(value.month() as u32)),
            month_name: Some(value.month().into()),
            day: Some(value.day() as u32),
            day_leading_zero: Some(add_leading_zero(value.day() as u32)),
            day_weekday: Some(value.weekday().into()),
        }
    }
}

fn add_leading_zero(value: u32) -> String{
    if value < 10{
        format!("0{}", value)
    }else{
        value.to_string()
    }
}

/// Represents a Keyword, optionally with a GND ID
#[derive(Deserialize, Serialize, Debug, Encode, Decode, Clone, PartialEq)]
pub struct Keyword{
    pub title: String,
    pub gnd: Option<Identifier>,
}

#[derive(Serialize, Deserialize, Encode, Decode)]
pub struct PreparedLicense{
    CC0: bool,
    CC_BY_4: bool,
    CC_BY_SA_4: bool,
    CC_BY_ND_4: bool,
    CC_BY_NC_4: bool,
    CC_BY_NC_SA_4: bool,
    CC_BY_NC_ND_4: bool,
    other: String,
}

/// Holds all different (CC) licenses or a custom license
#[derive(Deserialize, Serialize, Debug, Encode, Decode, Clone, PartialEq)]
pub enum License{
    CC0,
    CC_BY_4,
    CC_BY_SA_4,
    CC_BY_ND_4,
    CC_BY_NC_4,
    CC_BY_NC_SA_4,
    CC_BY_NC_ND_4,
    Other(String),
}

/// implement from License -> PreparedLicense
impl From<License> for PreparedLicense{
    fn from(license: License) -> Self{
        match license{
            License::CC0 => PreparedLicense{CC0: true, CC_BY_4: false, CC_BY_SA_4: false, CC_BY_ND_4: false, CC_BY_NC_4: false, CC_BY_NC_SA_4: false, CC_BY_NC_ND_4: false, other: String::new()},
            License::CC_BY_4 => PreparedLicense{CC0: false, CC_BY_4: true, CC_BY_SA_4: false, CC_BY_ND_4: false, CC_BY_NC_4: false, CC_BY_NC_SA_4: false, CC_BY_NC_ND_4: false, other: String::new()},
            License::CC_BY_SA_4 => PreparedLicense{CC0: false, CC_BY_4: false, CC_BY_SA_4: true, CC_BY_ND_4: false, CC_BY_NC_4: false, CC_BY_NC_SA_4: false, CC_BY_NC_ND_4: false, other: String::new()},
            License::CC_BY_ND_4 => PreparedLicense{CC0: false, CC_BY_4: false, CC_BY_SA_4: false, CC_BY_ND_4: true, CC_BY_NC_4: false, CC_BY_NC_SA_4: false, CC_BY_NC_ND_4: false, other: String::new()},
            License::CC_BY_NC_4 => PreparedLicense{CC0: false, CC_BY_4: false, CC_BY_SA_4: false, CC_BY_ND_4: false, CC_BY_NC_4: true, CC_BY_NC_SA_4: false, CC_BY_NC_ND_4: false, other: String::new()},
            License::CC_BY_NC_SA_4 => PreparedLicense{CC0: false, CC_BY_4: false, CC_BY_SA_4: false, CC_BY_ND_4: false, CC_BY_NC_4: false, CC_BY_NC_SA_4: true, CC_BY_NC_ND_4: false, other: String::new()},
            License::CC_BY_NC_ND_4 => PreparedLicense{CC0: false, CC_BY_4: false, CC_BY_SA_4: false, CC_BY_ND_4: false, CC_BY_NC_4: false, CC_BY_NC_SA_4: false, CC_BY_NC_ND_4: true, other: String::new()},
            License::Other(other) => PreparedLicense{CC0: false, CC_BY_4: false, CC_BY_SA_4: false, CC_BY_ND_4: false, CC_BY_NC_4: false, CC_BY_NC_SA_4: false, CC_BY_NC_ND_4: false, other},
        }
    }
}

/// Represents a single entry in the Table of Contents
#[derive(Serialize, Deserialize, Encode, Decode)]
pub struct TocEntry{
    pub title: String,
    pub level: u32,
    #[bincode(with_serde)]
    pub id: uuid::Uuid,
    pub children: Vec<TocEntry>
}

#[derive(Serialize, Deserialize, Encode, Decode)]
pub struct PreparedSection{
    #[bincode(with_serde)]
    pub id: uuid::Uuid,
    pub sub_sections: Vec<PreparedSection>,
    pub children: Vec<PreparedContentBlock>,
    pub metadata: PreparedSectionMetadata,
    pub visible_in_toc: bool,
    pub endnotes: Vec<PreparedEndnote>
}

#[derive(Serialize, Deserialize, Encode, Decode, Debug, Clone)]
pub struct PreparedEndnote{
    pub num: usize,
    #[bincode(with_serde)]
    pub id: uuid::Uuid,
    pub content: String,
}

#[derive(Serialize, Deserialize, Encode, Decode)]
pub struct PreparedSectionMetadata{
    pub title: String,
    pub toc_title_subtitle_override: Option<String>,
    pub subtitle: Option<String>,
    pub authors: Vec<PersonOrString>,
    pub editors: Vec<PersonOrString>,
    pub web_url: Option<String>,
    pub identifiers: Vec<Identifier>,
    pub published: Option<DetailedDate>,
    #[bincode(with_serde)]
    pub lang: Option<Language>,
    /// Optional custom fields as JSON
    pub custom_fields: JsonMap,
}

/// An author/editor as sent to the rendering server and shown in API responses: either a stored
/// person or a free-text name.
///
/// Deliberately holds a [`PersonV2`], not the current [`Person`]: this type is part of the
/// bincode wire format to the rendering server, which doesn't know about (and doesn't need) a
/// person's [`PersonScope`]. Convert with `PersonV2::from(person)`.
#[derive(Deserialize, Serialize, Debug, Encode, Decode, Clone)]
pub enum PersonOrString{
    Person(PersonV2),
    NameString(String)
}

impl Eq for PersonOrString {}

impl PartialEq<Self> for PersonOrString {
    fn eq(&self, other: &Self) -> bool {
        match self{
            PersonOrString::Person(person1) => {
                if let PersonOrString::Person(person2) = other{
                    return person1.eq(person2)
                }
            }
            PersonOrString::NameString(ns1) => {
                if let PersonOrString::NameString(ns2) = other{
                    return ns1.eq(ns2)
                }
            }
        }
        false
    }
}

impl PartialOrd<Self> for PersonOrString {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for PersonOrString{
    fn cmp(&self, other: &Self) -> Ordering {
        let cmp_a = match self{
            PersonOrString::Person(person) => &person.last_names,
            PersonOrString::NameString(ns) => ns.split(" ").last().unwrap_or(""),
        };

        let cmp_b = match other{
            PersonOrString::Person(person) => &person.last_names,
            PersonOrString::NameString(ns) => ns.split(" ").last().unwrap_or(""),
        };

        cmp_a.cmp(&cmp_b)
    }
}

#[derive(Serialize, Deserialize, Encode, Decode, Debug, Clone)]
pub struct PreparedContentBlock{
    pub id: String,
    pub block_type: BlockType,
    pub html: String,
}

#[derive(Debug, Serialize, Deserialize, Encode, Decode, Clone, PartialEq)]
pub enum BlockType{
    Paragraph,
    Heading,
    Raw,
    List,
    Quote,
    Image
}

/// Context of the Handlebars templates of v2 templates, sent as JSON in a [`crate::RenderingRequestV2`].
///
/// The content of a v2 project is defined by the layout of its template: one section per root
/// view, the sections of their sub views and the children the user added. Every section carries the
/// values of its view's fields under the field names, next to the structural keys `id`, `view`,
/// `sub` and `children` (which therefore can't be field names).
///
/// ```text
/// {
///   "project": {"id", "title", "description", "template_id"},
///   "views": {"<root view>": <section>},
///   "aggregated": {"<persons field>": [<person>]},   // over every exported section, deduplicated
///   "warnings": ["..."]
/// }
/// <section> = {"id", "view", "<field>": <value>, ..., "sub": {"<sub view>": <section>}, "children": [<section>]}
/// ```
///
/// Values by field type (see [`PreparedValue`]): text-like fields, `csl_style` and `ddc` are
/// strings, numbers numbers, checkboxes booleans, dates [`DetailedDate`], date times
/// [`PreparedDateTime`], times [`DetailedTime`], radio / single select [`PreparedChoice`], multiple
/// select / uploads / persons / languages / GND tags always arrays, block editors
/// [`PreparedContent`], field groups objects, lists arrays of objects. Fields without value are
/// missing.
///
/// Porting templates of the legacy layout (`metadata`, `settings`, `contents` → `section`):
///
/// | Old path | New path |
/// |---|---|
/// | `metadata.X` | `views.metadata.X` |
/// | `settings.cover_image_path` | `views.settings.cover_image.0.path` |
/// | `settings.X` | `views.settings.X` |
/// | `sections` | `views.contents.children` |
/// | section `children` (blocks) | `content.blocks` |
/// | section `endnotes` | `content.endnotes` |
/// | section `sub_sections` | `children` |
/// | `section.metadata.X` | `section.X` |
/// | `section.metadata.lang` | `section.language.0` |
/// | combined authors / editors | `aggregated.authors` / `aggregated.editors` |
#[derive(Serialize, Debug, Clone)]
pub struct PreparedProjectV2 {
    pub project: PreparedProjectInfo,
    /// Section of each root view, keyed by view name
    pub views: HashMap<String, PreparedSectionV2>,
    /// For every `persons` field name: the persons of that field over all exported sections,
    /// deduplicated and sorted by last name
    pub aggregated: HashMap<String, Vec<PersonOrString>>,
    /// Problems found while preparing, e.g. required fields without value
    pub warnings: Vec<String>,
}

#[derive(Serialize, Debug, Clone)]
pub struct PreparedProjectInfo {
    pub id: uuid::Uuid,
    pub title: String,
    pub description: Option<String>,
    pub template_id: uuid::Uuid,
}

/// A section of a v2 project, see [`PreparedProjectV2`]
#[derive(Serialize, Debug, Clone)]
pub struct PreparedSectionV2 {
    pub id: uuid::Uuid,
    /// Name of the view the section is an instance of
    pub view: String,
    /// Values by field name
    #[serde(flatten)]
    pub values: PreparedValues,
    /// Sections of the view's sub views, keyed by view name
    pub sub: HashMap<String, PreparedSectionV2>,
    /// Sections added by the user, in order
    pub children: Vec<PreparedSectionV2>,
}

pub type PreparedValues = std::collections::BTreeMap<String, PreparedValue>;

/// Value of a field, see [`PreparedProjectV2`] for which type yields which variant
#[derive(Serialize, Debug, Clone)]
#[serde(untagged)]
pub enum PreparedValue {
    Text(String),
    Int(i64),
    Float(f64),
    Bool(bool),
    Date(DetailedDate),
    DateTime(PreparedDateTime),
    Time(DetailedTime),
    Choice(PreparedChoice),
    Choices(Vec<PreparedChoice>),
    Content(PreparedContent),
    Files(Vec<PreparedFile>),
    Group(PreparedValues),
    List(Vec<PreparedValues>),
    Persons(Vec<PersonOrString>),
    Languages(Vec<Language>),
    Keywords(Vec<Keyword>),
}

#[derive(Serialize, Debug, Clone)]
pub struct PreparedDateTime {
    pub date: DetailedDate,
    pub time: DetailedTime,
    /// ISO 8601 without time zone, e.g. `2026-12-18T14:05:00`
    pub iso: String,
}

impl From<NaiveDateTime> for PreparedDateTime {
    fn from(value: NaiveDateTime) -> Self {
        PreparedDateTime {
            date: value.date().into(),
            time: value.time().into(),
            iso: value.format("%Y-%m-%dT%H:%M:%S").to_string(),
        }
    }
}

/// A time of day in its parts, so templates can format it as they like
#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct DetailedTime {
    /// 0..=23
    pub hour: u32,
    pub hour_leading_zero: String,
    /// 1..=12, for the 12-hour clock
    pub hour_12: u32,
    /// Whether the time is before noon, for the 12-hour clock
    pub am: bool,
    pub minute: u32,
    pub minute_leading_zero: String,
    pub second: u32,
    pub second_leading_zero: String,
    /// ISO 8601, e.g. `14:05:00`
    pub iso: String,
}

impl From<chrono::NaiveTime> for DetailedTime {
    fn from(value: chrono::NaiveTime) -> Self {
        let (pm, hour_12) = value.hour12();
        DetailedTime {
            hour: value.hour(),
            hour_leading_zero: add_leading_zero(value.hour()),
            hour_12,
            am: !pm,
            minute: value.minute(),
            minute_leading_zero: add_leading_zero(value.minute()),
            second: value.second(),
            second_leading_zero: add_leading_zero(value.second()),
            iso: value.format("%H:%M:%S").to_string(),
        }
    }
}

/// Value of a radio button or select
#[derive(Serialize, Debug, Clone)]
pub struct PreparedChoice {
    /// Name of the selected option, `None` for free text
    pub name: Option<String>,
    /// Label of the selected option (its name if it has none), or the free text
    pub label: String,
    /// Whether this is free text instead of an option
    pub other: bool,
}

/// Content of a block editor
#[derive(Serialize, Debug, Clone)]
pub struct PreparedContent {
    /// Id of the document
    pub id: uuid::Uuid,
    pub blocks: Vec<PreparedContentBlock>,
    /// Endnotes of this document, numbered from 1
    pub endnotes: Vec<PreparedEndnote>,
}

/// An uploaded file, available to the template at `path`
#[derive(Serialize, Debug, Clone)]
pub struct PreparedFile {
    pub id: uuid::Uuid,
    pub filename: String,
    /// `uploads/<id>`
    pub path: String,
}

#[cfg(test)]
mod person_or_string_tests {
    use super::*;

    #[test]
    fn sorts_by_last_name() {
        let mut persons = [
            PersonOrString::NameString("Ada Lovelace".to_string()),
            PersonOrString::NameString("Grace Hopper".to_string()),
            PersonOrString::NameString("Alan Turing".to_string()),
        ];
        persons.sort();
        let names: Vec<_> = persons
            .iter()
            .map(|p| match p {
                PersonOrString::NameString(name) => name.as_str(),
                PersonOrString::Person(_) => unreachable!(),
            })
            .collect();
        assert_eq!(names, ["Grace Hopper", "Ada Lovelace", "Alan Turing"]);
    }
}

#[cfg(test)]
mod json_map_tests {
    use super::*;

    #[test]
    fn json_map_bincode_roundtrip() {
        let mut map = HashMap::new();
        map.insert("a".to_string(), serde_json::json!({"x": [1, 2.5, null, "s"], "y": true}));
        map.insert("b".to_string(), serde_json::json!("text"));
        let map = JsonMap(map);
        let bytes = bincode::encode_to_vec(&map, bincode::config::standard()).unwrap();
        let (decoded, _): (JsonMap, _) = bincode::decode_from_slice(&bytes, bincode::config::standard()).unwrap();
        assert_eq!(map, decoded);
    }

    #[test]
    fn empty_json_map_matches_empty_hashmap_encoding() {
        let a = bincode::encode_to_vec(JsonMap::default(), bincode::config::standard()).unwrap();
        let b = bincode::encode_to_vec(HashMap::<String, String>::new(), bincode::config::standard()).unwrap();
        assert_eq!(a, b);
    }
}

#[cfg(test)]
mod detailed_time_tests {
    use super::*;

    #[test]
    fn splits_times() {
        let time = DetailedTime::from(chrono::NaiveTime::from_hms_opt(14, 5, 9).unwrap());
        assert_eq!((time.hour, time.hour_12, time.am), (14, 2, false));
        assert_eq!(time.hour_leading_zero, "14");
        assert_eq!(time.minute_leading_zero, "05");
        assert_eq!(time.second_leading_zero, "09");
        assert_eq!(time.iso, "14:05:09");
        let midnight = DetailedTime::from(chrono::NaiveTime::from_hms_opt(0, 0, 0).unwrap());
        assert_eq!((midnight.hour_12, midnight.am), (12, true));
    }
}
