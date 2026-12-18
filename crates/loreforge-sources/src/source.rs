//! The trait every metadata source implements, and what a source returns.

use std::collections::BTreeMap;
use std::fmt::Debug;

use loreforge_formats::BookMetadata;

use crate::http::{BoxFuture, HttpClient};
use crate::{Query, SourceError};

/// A metadata field a source can fill, used to judge how complete a record is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Field {
    /// The title.
    Title,
    /// The authors.
    Authors,
    /// Tags.
    Tags,
    /// The publication date.
    Published,
    /// The description.
    Comments,
    /// The publisher.
    Publisher,
    /// Languages.
    Languages,
    /// The series.
    Series,
    /// The rating.
    Rating,
    /// One identifier scheme, e.g. `isbn`.
    Identifier(&'static str),
}

impl Field {
    /// Whether `metadata` has a value for this field ("Unknown" authors count as none).
    #[must_use]
    pub fn is_filled(self, metadata: &BookMetadata) -> bool {
        match self {
            Self::Title => metadata.title.is_some(),
            Self::Authors => metadata.authors.iter().any(|author| author != "Unknown"),
            Self::Tags => !metadata.tags.is_empty(),
            Self::Published => metadata.published.is_some(),
            Self::Comments => metadata.comments.is_some(),
            Self::Publisher => metadata.publisher.is_some(),
            Self::Languages => !metadata.languages.is_empty(),
            Self::Series => metadata.series.is_some(),
            Self::Rating => metadata.rating.is_some(),
            Self::Identifier(scheme) => metadata.identifiers.contains_key(scheme),
        }
    }
}

/// One book as one source describes it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Record {
    metadata: BookMetadata,
    has_cover: bool,
}

impl Record {
    /// A record of `metadata`, saying whether the source has a cover for it.
    #[must_use]
    pub const fn new(metadata: BookMetadata, has_cover: bool) -> Self {
        Self {
            metadata,
            has_cover,
        }
    }

    /// The book's metadata.
    #[must_use]
    pub const fn metadata(&self) -> &BookMetadata {
        &self.metadata
    }

    /// Whether the source says it has a cover for the book.
    #[must_use]
    pub const fn has_cover(&self) -> bool {
        self.has_cover
    }

    /// The metadata, taking it out of the record.
    #[must_use]
    pub fn into_metadata(self) -> BookMetadata {
        self.metadata
    }
}

/// A web service that finds books' metadata or covers.
///
/// Implement it to add a source; give the downloader a list of them (see
/// [`crate::MetadataDownloader::with_sources`]). Methods return boxed futures, rather than
/// being `async fn`, so that sources of different types can sit in one list.
pub trait MetadataSource: Debug + Send + Sync {
    /// The source's name, e.g. "Google".
    fn name(&self) -> &'static str;

    /// Whether the source finds metadata ([`Self::identify`] does something).
    fn identifies(&self) -> bool;

    /// Whether the source finds covers ([`Self::download_cover`] does something).
    fn has_covers(&self) -> bool;

    /// The fields the source fills when it knows them, to judge how complete a record is.
    fn touched_fields(&self) -> &'static [Field];

    /// Whether a record's "has a cover" flag can be trusted when ranking records. Calibre
    /// does not trust Google's, for example.
    fn cover_flags_are_reliable(&self) -> bool {
        true
    }

    /// Find books matching `query`, most relevant first.
    ///
    /// # Errors
    ///
    /// A [`SourceError`] if the service cannot be reached or its answer read.
    fn identify<'a>(
        &'a self,
        http: &'a dyn HttpClient,
        query: &'a Query,
    ) -> BoxFuture<'a, Result<Vec<Record>, SourceError>>;

    /// Download the cover of the book with `identifiers`, if the source has one.
    ///
    /// # Errors
    ///
    /// A [`SourceError`] if the service cannot be reached.
    fn download_cover<'a>(
        &'a self,
        http: &'a dyn HttpClient,
        identifiers: &'a BTreeMap<String, String>,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, SourceError>>;
}
